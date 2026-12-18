//! One lock protects slot claims and ordered, bounded enqueues. Socket I/O
//! happens on the connection threads, never while holding this lock.
use pair_wire::{Key, Packet, Room, random};
use std::{
    collections::HashMap,
    sync::mpsc::SyncSender,
    time::{Duration, Instant},
};
use subtle::ConstantTimeEq;

type Queue = SyncSender<Packet>;
struct Slot {
    ticket: Key,
    live: Option<Queue>,
}
struct Pair {
    slots: [Slot; 2],
    claimed: bool,
    epoch: u64,
    expires: Instant,
    lost: Option<Instant>,
}

impl Pair {
    fn ready(&self) -> bool {
        self.slots.iter().all(|s| s.live.is_some())
    }

    fn expired(&self) -> bool {
        Instant::now() >= self.expires
            || self
                .lost
                .is_some_and(|t| t.elapsed() >= Duration::from_secs(300))
    }
}

pub struct Rooms {
    credential: Key,
    pairs: HashMap<Room, Pair>,
}

#[derive(Clone, Copy)]
pub struct Member {
    room: Room,
    side: usize,
    ticket: Key,
}

impl Rooms {
    pub fn new(credential: Key) -> Self {
        Self {
            credential,
            pairs: HashMap::new(),
        }
    }

    pub fn claim(&mut self, request: Packet, tx: Queue) -> Result<Member, Packet> {
        self.pairs.retain(|_, p| !p.expired());
        let (room, side) = match request {
            Packet::Create(id, key)
                if bool::from(self.credential.ct_eq(&key))
                    && self.pairs.len() < 16
                    && !self.pairs.contains_key(&id) =>
            {
                let slot = || {
                    Ok(Slot {
                        ticket: random().map_err(|_| Packet::Denied)?,
                        live: None,
                    })
                };
                self.pairs.insert(
                    id,
                    Pair {
                        slots: [slot()?, slot()?],
                        claimed: false,
                        epoch: 0,
                        expires: Instant::now() + Duration::from_secs(600),
                        lost: None,
                    },
                );
                (id, 0)
            }
            Packet::Join(id) => {
                let pair = self.pairs.get_mut(&id).ok_or(Packet::Denied)?;
                if pair.claimed || pair.slots[0].live.is_none() {
                    return Err(Packet::Denied);
                }
                pair.claimed = true;
                pair.expires = Instant::now() + Duration::from_secs(2400);
                (id, 1)
            }
            Packet::Resume(id, ticket) => {
                let pair = self
                    .pairs
                    .get(&id)
                    .filter(|p| p.claimed)
                    .ok_or(Packet::Denied)?;
                let side = pair
                    .slots
                    .iter()
                    .position(|s| bool::from(s.ticket.ct_eq(&ticket)))
                    .ok_or(Packet::Denied)?;
                if pair.slots[side].live.is_some() {
                    return Err(Packet::Busy);
                }
                (id, side)
            }
            _ => return Err(Packet::Denied),
        };
        let pair = self.pairs.get_mut(&room).unwrap();
        let ticket = pair.slots[side].ticket;
        tx.try_send(Packet::Ticket(ticket))
            .map_err(|_| Packet::Denied)?;
        pair.slots[side].live = Some(tx);
        if pair.ready() {
            pair.lost = None;
            pair.epoch += 1;
            if pair.slots.iter().any(|s| {
                s.live
                    .as_ref()
                    .unwrap()
                    .try_send(Packet::Ready(pair.epoch))
                    .is_err()
            }) {
                self.pairs.remove(&room);
                return Err(Packet::Denied);
            }
        }
        Ok(Member { room, side, ticket })
    }

    fn get(&mut self, m: Member) -> Option<&mut Pair> {
        self.pairs
            .get_mut(&m.room)
            .filter(|p| p.slots[m.side].ticket == m.ticket)
    }

    pub fn route(&mut self, m: Member, request: Packet) -> bool {
        let Some(pair) = self.get(m) else {
            return false;
        };
        if pair.expired() {
            self.pairs.remove(&m.room);
            return false;
        }
        match request {
            Packet::Data(epoch, data) if epoch <= pair.epoch && epoch != 0 => {
                if epoch < pair.epoch || !pair.ready() {
                    return true; // raced Pause
                }
                if pair.slots[1 - m.side]
                    .live
                    .as_ref()
                    .unwrap()
                    .try_send(Packet::Data(epoch, data))
                    .is_ok()
                {
                    return true;
                }
            }
            Packet::Resume(id, key)
                if id == m.room
                    && bool::from(key.ct_eq(&m.ticket))
                    && pair.slots[m.side]
                        .live
                        .as_ref()
                        .unwrap()
                        .try_send(Packet::Ticket(key))
                        .is_ok() =>
            {
                return true;
            }
            _ => {}
        }
        // Closing the queues preserves frames already in flight, including
        // the final acknowledgment. No more data can enter this room.
        self.pairs.remove(&m.room);
        false
    }

    pub fn disconnect(&mut self, m: Member) {
        let Some(pair) = self.get(m) else { return };
        pair.slots[m.side].live = None;
        pair.lost.get_or_insert_with(Instant::now);
        if !pair.claimed
            || pair.slots[1 - m.side]
                .live
                .as_ref()
                .is_some_and(|q| q.try_send(Packet::Pause).is_err())
        {
            self.pairs.remove(&m.room);
        }
    }

    pub fn expire(&mut self) {
        self.pairs.retain(|_, p| !p.expired());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::sync_channel;

    #[test]
    fn creation_and_ticket_ownership() {
        let id = [1; 16];
        let key = [2; 32];
        let mut rooms = Rooms::new(key);
        let claim = |p| {
            let (tx, rx) = sync_channel(8);
            (p, tx, rx)
        };
        let rejected = |rooms: &mut Rooms, p| {
            let (request, tx, _rx) = claim(p);
            rooms.claim(request, tx).err().unwrap()
        };
        assert!(matches!(
            rejected(&mut rooms, Packet::Create(id, [0; 32])),
            Packet::Denied
        ));
        let (request, tx, creator) = claim(Packet::Create(id, key));
        let a = rooms.claim(request, tx).ok().unwrap();
        assert!(matches!(
            rejected(&mut rooms, Packet::Create(id, key)),
            Packet::Denied
        ));
        let (request, tx, joiner) = claim(Packet::Join(id));
        let b = rooms.claim(request, tx).ok().unwrap();
        let Packet::Ticket(at) = creator.try_recv().unwrap() else {
            panic!()
        };
        let Packet::Ticket(bt) = joiner.try_recv().unwrap() else {
            panic!()
        };
        assert_ne!(at, bt);
        assert!(matches!(creator.try_recv(), Ok(Packet::Ready(1))));
        assert!(matches!(joiner.try_recv(), Ok(Packet::Ready(1))));
        assert!(matches!(
            rejected(&mut rooms, Packet::Resume(id, bt)),
            Packet::Busy
        ));
        rooms.disconnect(b);
        assert!(matches!(creator.try_recv(), Ok(Packet::Pause)));
        assert!(matches!(
            rejected(&mut rooms, Packet::Join(id)),
            Packet::Denied
        ));
        assert!(matches!(
            rejected(&mut rooms, Packet::Resume(id, key)),
            Packet::Denied
        ));
        let (request, tx, resumed) = claim(Packet::Resume(id, bt));
        let restored = rooms.claim(request, tx).ok().unwrap();
        assert!(matches!(resumed.try_recv(),Ok(Packet::Ticket(t)) if t==bt));
        assert!(matches!(resumed.try_recv(), Ok(Packet::Ready(2))));
        assert!(rooms.route(restored, Packet::Resume(id, bt)));
        assert!(matches!(resumed.try_recv(),Ok(Packet::Ticket(t)) if t==bt));
        assert!(rooms.route(a, Packet::Data(1, vec![1])));
        assert!(resumed.try_recv().is_err());
        assert!(rooms.route(a, Packet::Data(2, vec![2])));
        assert!(matches!(resumed.try_recv(),Ok(Packet::Data(2,d)) if d==[2]));
        assert!(!rooms.route(restored, Packet::Close));
        assert!(matches!(
            rejected(&mut rooms, Packet::Resume(id, at)),
            Packet::Denied
        ));
    }

    #[test]
    fn unclaimed_room_times_out_and_slow_readers_are_bounded() {
        let id = [1; 16];
        let key = [2; 32];
        let mut rooms = Rooms::new(key);
        let (tx, _rx) = sync_channel(2);
        let dead = rooms.claim(Packet::Create(id, key), tx).ok().unwrap();
        rooms.pairs.get_mut(&id).unwrap().expires = Instant::now();
        let (tx, _other) = sync_channel(2);
        assert!(matches!(
            rooms.claim(Packet::Join(id), tx),
            Err(Packet::Denied)
        ));
        let (tx, _a) = sync_channel(2);
        let live = rooms.claim(Packet::Create(id, key), tx).ok().unwrap();
        rooms.disconnect(dead);
        let (tx, _b) = sync_channel(2);
        assert!(rooms.claim(Packet::Join(id), tx).is_ok());
        assert!(!rooms.route(live, Packet::Data(1, vec![1])));
        assert!(rooms.pairs.is_empty());
    }
}
