//! A fresh ordered Noise channel per attachment. The routing ticket and
//! WebSocket epoch are deliberately insufficient to authenticate a peer.
use super::{FRAME_VERSION, Role, loopback::Link};
use pair_wire::{Key, Room, invalid};
use serde::{Serialize, de::DeserializeOwned};
use std::{io, time::Duration};
use zeroize::Zeroizing;

const PROTOCOL: &str = "Noise_NNpsk0_25519_ChaChaPoly_SHA256";
const PLAIN: usize = 60 * 1024;
const TAG: usize = 16;
const HANDSHAKE: usize = 48; // ephemeral + tag over empty payload
const TIMEOUT: Duration = Duration::from_secs(30);

fn failed(_: snow::Error) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "Noise authentication failed")
}

fn builder<'a>(key: &'a Key, prologue: &'a [u8]) -> io::Result<snow::Builder<'a>> {
    snow::Builder::new(PROTOCOL.parse().map_err(failed)?)
        .prologue(prologue)
        .map_err(failed)?
        .psk(0, key)
        .map_err(failed)
}

fn context(room: Room, generation: u64) -> Vec<u8> {
    [
        b"pair1/trusted/starter/joiner/".as_slice(),
        &[FRAME_VERSION],
        &room,
        &[u8::from(generation != 0)],
        &generation.to_be_bytes(),
    ]
    .concat()
}

pub struct Secure<'a, 'b> {
    pub link: &'a mut Link<'b>,
    noise: snow::TransportState,
    pub code: String,
}

impl<'a, 'b> Secure<'a, 'b> {
    pub fn handshake(link: &'a mut Link<'b>, key: &Key, resume: bool) -> io::Result<Self> {
        let mut scratch = [0; HANDSHAKE];
        let (handshake, generation) = match link.role {
            Role::Starter => {
                if resume {
                    link.attempt = link.attempt.checked_add(1).ok_or_else(invalid)?;
                }
                let mut h = builder(key, &context(link.room, link.attempt))?
                    .build_initiator()
                    .map_err(failed)?;
                let n = h.write_message(&[], &mut scratch).map_err(failed)?;
                link.send([link.attempt.to_be_bytes().as_slice(), &scratch[..n]].concat())?;
                let reply = link.receive(TIMEOUT)?;
                if reply.len() != HANDSHAKE
                    || h.read_message(&reply, &mut scratch).map_err(failed)? != 0
                {
                    return Err(invalid());
                }
                (h, link.attempt)
            }
            Role::Joiner => {
                let msg = link.receive(TIMEOUT)?;
                if msg.len() != 8 + HANDSHAKE {
                    return Err(invalid());
                }
                let n = u64::from_be_bytes(msg[..8].try_into().unwrap());
                if (!resume && n != 0) || (resume && n <= link.confirmed) {
                    return Err(invalid());
                }
                let mut h = builder(key, &context(link.room, n))?
                    .build_responder()
                    .map_err(failed)?;
                if h.read_message(&msg[8..], &mut scratch).map_err(failed)? != 0 {
                    return Err(invalid());
                }
                let len = h.write_message(&[], &mut scratch).map_err(failed)?;
                link.send(scratch[..len].to_vec())?;
                (h, n)
            }
        };
        let code = handshake.get_handshake_hash()[..16]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|b| format!("{:02x}{:02x}", b[0], b[1]))
            .collect::<Vec<_>>()
            .join(" ");
        let noise = handshake.into_transport_mode().map_err(failed)?;
        let mut channel = Self { link, noise, code };
        channel.write(&("confirm", channel.link.role, generation))?;
        let (tag, peer, seen): (String, Role, u64) = channel.read(TIMEOUT)?;
        if tag != "confirm" || peer == channel.link.role || seen != generation {
            return Err(invalid());
        }
        channel.link.confirmed = generation;
        Ok(channel)
    }

    pub fn write<T: Serialize>(&mut self, record: &T) -> io::Result<()> {
        let bytes = self.seal(record)?;
        self.link.send(bytes)
    }

    pub fn seal<T: Serialize>(&mut self, record: &T) -> io::Result<Vec<u8>> {
        let plain =
            Zeroizing::new(serde_json::to_vec(&(FRAME_VERSION, record)).map_err(|_| invalid())?);
        if plain.len() > PLAIN {
            return Err(invalid());
        }
        let mut bytes = vec![0; plain.len() + TAG];
        let n = self
            .noise
            .write_message(&plain, &mut bytes)
            .map_err(failed)?;
        bytes.truncate(n);
        Ok(bytes)
    }

    pub fn read<T: DeserializeOwned>(&mut self, timeout: Duration) -> io::Result<T> {
        let bytes = self.link.receive(timeout)?;
        self.open(&bytes)
    }

    pub fn open<T: DeserializeOwned>(&mut self, bytes: &[u8]) -> io::Result<T> {
        if !(TAG..=PLAIN + TAG).contains(&bytes.len()) {
            return Err(invalid());
        }
        let mut plain = Zeroizing::new(vec![0; bytes.len()]);
        let n = self.noise.read_message(bytes, &mut plain).map_err(failed)?;
        let (FRAME_VERSION, record): (u8, T) =
            serde_json::from_slice(&plain[..n]).map_err(|_| invalid())?
        else {
            return Err(invalid());
        };
        Ok(record)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::remote::bridge::Frame;
    use crate::remote::protocol::{Conversation, EXTENDED, INITIAL, MAX_TEXT};

    #[test]
    fn the_last_slot_fits_with_maximal_json_escaping() {
        let (mut a, mut b) = (Conversation::default(), Conversation::default());
        for n in 0..EXTENDED {
            if n == INITIAL {
                b.apply(a.decide(b.report()).unwrap()).unwrap();
                a.extend().unwrap();
                b.apply(a.decide(b.report()).unwrap()).unwrap();
                b.apply(a.decide(b.report()).unwrap()).unwrap();
            }
            let text = if n + 1 == EXTENDED {
                "\u{1}".repeat(MAX_TEXT)
            } else {
                "hi".into()
            };
            b.enqueue(Role::Joiner, text).unwrap();
            let report = Frame::Report(b.report());
            assert!(serde_json::to_vec(&(FRAME_VERSION, &report)).unwrap().len() <= PLAIN);
            let update = a.decide(b.report()).unwrap();
            if n + 1 == EXTENDED {
                assert!(
                    serde_json::to_vec(&(FRAME_VERSION, Frame::Update(update)))
                        .unwrap()
                        .len()
                        <= PLAIN
                );
                break;
            }
            b.apply(update).unwrap();
        }
    }
}
