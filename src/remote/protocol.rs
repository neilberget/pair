//! Ordered conversation over a duplex stream. Only the starter assigns log
//! positions. A request ID is stable across retries and local to its author.
//! The log is small enough to compare its entire ID prefix on each round.
use crate::{LIMIT, Result};
use serde::{Deserialize, Serialize};

pub const MAX_TEXT: usize = 8192;
pub const INITIAL: usize = LIMIT as usize;
pub const EXTENDED: usize = 2 * INITIAL;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Role {
    Starter,
    Joiner,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Handoff {
    Waiting,
    Dispatching,
    Queued,
    Shown,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub id: u32,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Message {
    pub author: Role,
    pub request: Request,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub message: Message,
    pub handoff: Handoff,
}

impl Entry {
    fn receipt(&mut self, next: Handoff) -> Result {
        use Handoff::*;
        if next != self.handoff
            && !matches!(
                (self.handoff, next),
                (Waiting, _) | (Dispatching, Queued | Failed)
            )
        {
            return Err("conflicting handoff receipt".into());
        }
        self.handoff = next;
        Ok(())
    }
}

// No local identity, paths, wake instructions or peer-provided terminal events
// belong in these records. Each turn carries at most one body per direction.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Report {
    seen: Vec<(Role, u32, Handoff)>,
    proposal: Option<Request>,
    limit: usize,
    finishing: bool,
    drained: bool,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Update {
    next: Option<(usize, Message)>,
    receipts: Vec<Handoff>,
    limit: usize,
    limit_confirmed: bool,
    finishing: bool,
    final_count: Option<usize>,
    close: bool,
}

#[derive(Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Conversation {
    pub log: Vec<Entry>,
    pub pending: Option<Request>,
    next_id: u32,
    pub rejected: Option<u32>,
    pub peer_stored: usize,
    pub extended: bool,
    pub extension_confirmed: bool,
    pub finishing: bool,
    sealed: Option<usize>,
}

pub fn check_text(text: &str) -> Result {
    if text.len() > MAX_TEXT {
        return Err("remote message exceeds 8 KiB. Send a shorter excerpt".into());
    }
    if text.trim().is_empty() || text.contains('\0') {
        return Err("expected nonempty text without NUL".into());
    }
    Ok(())
}

impl Conversation {
    pub fn limit(&self) -> usize {
        if self.extension_confirmed {
            EXTENDED
        } else {
            INITIAL
        }
    }

    pub fn busy(&self, role: Role) -> bool {
        self.pending.is_some()
            || (role == Role::Starter
                && self.log[self.peer_stored..]
                    .iter()
                    .any(|e| e.message.author == role))
    }

    pub fn enqueue(&mut self, role: Role, text: String) -> Result<u32> {
        check_text(&text)?;
        if self.finishing {
            return Err("this pair is finishing".into());
        }
        if self.log.len() >= self.limit() {
            return Err(format!(
                "{} messages reached. Stop and ask the owner",
                self.limit()
            ));
        }
        if self.busy(role) {
            return Err("previous request pending".into());
        }
        self.next_id += 1;
        self.pending = Some(Request {
            id: self.next_id,
            text,
        });
        Ok(self.next_id)
    }

    pub fn extend(&mut self) -> Result {
        if self.finishing
            || self.extended
            || self.peer_stored != INITIAL
            || self.log.len() != INITIAL
        {
            return Err("can extend once, after both sides have stored 40 messages".into());
        }
        self.extended = true;
        Ok(())
    }

    fn commit(&mut self, message: Message) -> Result {
        let req = &message.request;
        check_text(&req.text)?;
        if self.sealed.is_some()
            || self.log.len() >= self.limit()
            || req.id == 0
            || self
                .log
                .iter()
                .any(|e| e.message.author == message.author && e.message.request.id >= req.id)
        {
            return Err("invalid remote commit".into());
        }
        self.log.push(Entry {
            message,
            handoff: Handoff::Waiting,
        });
        Ok(())
    }

    // The joiner always speaks first, including on a fresh stream after a
    // disconnect. Sending the same report twice must never create a new turn.
    pub fn report(&self) -> Report {
        Report {
            seen: self
                .log
                .iter()
                .map(|e| (e.message.author, e.message.request.id, e.handoff))
                .collect(),
            proposal: self.pending.clone(),
            // Acknowledge the offer even while local sends are still frozen.
            limit: if self.extended { EXTENDED } else { INITIAL },
            finishing: self.finishing,
            drained: self.sealed.is_some(),
        }
    }

    /// Starter only. Store the new state before sending the returned record.
    pub fn decide(&mut self, report: Report) -> Result<Update> {
        let ack = report.seen.len();
        if ack < self.peer_stored || ack > self.log.len() {
            return Err("inconsistent remote watermark".into());
        }
        for (e, (author, id, handoff)) in self.log.iter_mut().zip(report.seen) {
            if author != e.message.author || id != e.message.request.id {
                return Err("divergent remote history".into());
            }
            if author == Role::Starter {
                e.receipt(handoff)?;
            }
        }
        self.peer_stored = ack;
        match report.limit {
            INITIAL if !self.extension_confirmed => {}
            EXTENDED if self.extended => self.extension_confirmed = true,
            _ => return Err("unapproved message limit".into()),
        }
        if report.drained
            && (self.sealed != Some(ack) || !report.finishing || report.proposal.is_some())
        {
            return Err("unexpected finish acknowledgment".into());
        }
        self.finishing |= report.finishing;
        if let Some(request) = self.pending.take() {
            self.commit(Message {
                author: Role::Starter,
                request,
            })?;
        }
        if let Some(request) = report.proposal {
            let previous = self
                .log
                .iter()
                .find(|e| e.message.author == Role::Joiner && e.message.request.id == request.id);
            if let Some(entry) = previous {
                if entry.message.request != request {
                    return Err("request ID reused with different text".into());
                }
            } else if self.log.len() < self.limit() {
                self.commit(Message {
                    author: Role::Joiner,
                    request,
                })?;
            }
            // If the final slot was taken, its commit settles the losing
            // proposal on the joiner, even if this reply is lost.
        }
        if report.finishing && ack == self.log.len() {
            self.sealed = Some(ack);
        }
        Ok(Update {
            next: self.log.get(ack).map(|e| (ack + 1, e.message.clone())),
            receipts: self.log[..ack].iter().map(|e| e.handoff).collect(),
            limit: if self.extended { EXTENDED } else { INITIAL },
            limit_confirmed: self.extension_confirmed,
            finishing: self.finishing,
            final_count: self.sealed,
            close: report.drained,
        })
    }

    /// Joiner only. No wake is scheduled for an echo of our own proposal.
    pub fn apply(&mut self, update: Update) -> Result {
        if update.receipts.len() != self.log.len() {
            return Err("remote sequence gap".into());
        }
        for (entry, handoff) in self.log.iter_mut().zip(update.receipts) {
            if entry.message.author == Role::Joiner {
                entry.receipt(handoff)?;
            }
        }
        match (update.limit, update.limit_confirmed) {
            (INITIAL, false) if !self.extended => {}
            (EXTENDED, false) if self.log.len() == INITIAL && !self.extension_confirmed => {
                self.extended = true;
            }
            (EXTENDED, true) if self.extended => self.extension_confirmed = true,
            _ => return Err("invalid budget update".into()),
        }
        if let Some((n, message)) = update.next {
            if n != self.log.len() + 1 {
                return Err("unexpected message number".into());
            }
            if message.author == Role::Joiner
                && self.pending.take().as_ref() != Some(&message.request)
            {
                return Err("unrecognized echo".into());
            }
            self.commit(message)?;
            self.peer_stored = n;
            if n == self.limit()
                && let Some(request) = self.pending.take()
            {
                self.rejected = Some(request.id);
            }
        }
        self.finishing |= update.finishing;
        if let Some(n) = update.final_count {
            if n != self.log.len() || !self.finishing || self.pending.is_some() {
                return Err("premature final count".into());
            }
            self.sealed = Some(n);
        }
        if update.close && self.sealed.is_none() {
            return Err("premature close".into());
        }
        Ok(())
    }
}

impl Update {
    pub fn closed(&self) -> bool {
        self.close
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Role::*;

    #[test]
    fn retry_proposal_and_finish_across_a_lost_reply() {
        let (mut a, mut b) = (Conversation::default(), Conversation::default());
        b.enqueue(Joiner, "last line".into()).unwrap();
        b.finishing = true;
        a.decide(b.report()).unwrap(); // link died after durable commit
        b.apply(a.decide(b.report()).unwrap()).unwrap();
        assert_eq!(a.log, b.log);
        assert_eq!(a.log.len(), 1);
        a.decide(b.report()).unwrap(); // also lose the final count
        b.apply(a.decide(b.report()).unwrap()).unwrap();
        let end = a.decide(b.report()).unwrap();
        assert!(end.closed());
        b.apply(end).unwrap();
        assert!(a.enqueue(Starter, "late".into()).is_err());
    }

    #[test]
    fn conflicting_replay_and_forged_echo_are_rejected() {
        let (mut a, mut b) = (Conversation::default(), Conversation::default());
        b.enqueue(Joiner, "original".into()).unwrap();
        let mut u = a.decide(b.report()).unwrap();
        let mut retry = b.report();
        retry.proposal.as_mut().unwrap().text = "changed".into();
        assert!(a.decide(retry).is_err());
        u.next.as_mut().unwrap().1.request.text = "changed".into();
        assert!(b.apply(u).is_err());
    }

    #[test]
    fn peer_cannot_rewind_receipts_or_skip_a_number() {
        let (mut a, mut b) = (Conversation::default(), Conversation::default());
        a.enqueue(Starter, "first".into()).unwrap();
        let mut gap = a.decide(b.report()).unwrap();
        gap.next.as_mut().unwrap().0 = 2;
        assert!(b.apply(gap).is_err());
        b.apply(a.decide(b.report()).unwrap()).unwrap();
        b.log[0].handoff = Handoff::Queued;
        a.decide(b.report()).unwrap();
        b.log[0].handoff = Handoff::Waiting;
        assert!(a.decide(b.report()).is_err());
    }

    #[test]
    fn simultaneous_last_slot_and_lost_budget_update() {
        let (mut a, mut b) = (Conversation::default(), Conversation::default());
        for _ in 1..INITIAL {
            b.enqueue(Joiner, "hi".into()).unwrap();
            b.apply(a.decide(b.report()).unwrap()).unwrap();
        }
        a.enqueue(Starter, "last".into()).unwrap();
        let losing = b.enqueue(Joiner, "also last".into()).unwrap();
        b.apply(a.decide(b.report()).unwrap()).unwrap();
        assert_eq!(b.rejected, Some(losing));
        assert_eq!(a.log.len(), INITIAL);
        assert!(b.enqueue(Joiner, "too many".into()).is_err());
        b.apply(a.decide(b.report()).unwrap()).unwrap();
        a.extend().unwrap();
        a.decide(b.report()).unwrap();
        b.apply(a.decide(b.report()).unwrap()).unwrap();
        // Lose the acknowledgment, then lose its confirmation. Neither side
        // can send on the offer alone. Replaying the offer buys no extra slots.
        let lost = b.report();
        assert_eq!(lost.limit, EXTENDED);
        assert!(a.enqueue(Starter, "too early".into()).is_err());
        assert!(b.enqueue(Joiner, "too early".into()).is_err());
        a.decide(b.report()).unwrap();
        assert!(b.enqueue(Joiner, "still waiting".into()).is_err());
        b.apply(a.decide(b.report()).unwrap()).unwrap();
        b.enqueue(Joiner, "authorized".into()).unwrap();
        b.apply(a.decide(b.report()).unwrap()).unwrap();
        assert!(a.extend().is_err());
        assert_eq!(a.log, b.log);
        assert_eq!(a.log.len(), INITIAL + 1);
    }
}
