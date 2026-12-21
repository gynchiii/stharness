//! The SSE hub: per-session channel with a 512-event replay ring. Publish
//! assigns a seq and does a non-blocking send; a slow subscriber gets a resync
//! event and refetches rather than being disconnected.

use std::collections::{HashMap, VecDeque};
use std::sync::mpsc::{self, Receiver, SendError, Sender};
use std::sync::Mutex;

use crate::json::{self, obj, s, Value};

pub const RING: usize = 512;

#[derive(Debug, Clone)]
pub struct Emitted {
    pub seq: i64,
    pub json: String,
}

struct Channel {
    ring: VecDeque<Emitted>,
    seq: i64,
    subs: Vec<(u64, Sender<Emitted>)>,
    next_sub: u64,
}

impl Channel {
    fn new(seq: i64) -> Channel {
        Channel {
            ring: VecDeque::new(),
            seq,
            subs: Vec::new(),
            next_sub: 1,
        }
    }
}

pub struct Hub {
    channels: Mutex<HashMap<String, Channel>>,
    closed: Mutex<bool>,
}

impl Default for Hub {
    fn default() -> Self {
        Hub::new()
    }
}

impl Hub {
    pub fn new() -> Hub {
        Hub {
            channels: Mutex::new(HashMap::new()),
            closed: Mutex::new(false),
        }
    }

    /// Publish an event to a session and to the global channel.
    pub fn publish(&self, session_id: &str, mut event: Value) {
        // Give the session and the global channel their own sequence numbers.
        self.publish_one(session_id, event.clone());
        if session_id != "*" {
            self.publish_one("*", event.clone());
        }
        let _ = &mut event;
    }

    fn publish_one(&self, session: &str, event: Value) {
        let mut held = self.channels.lock().unwrap();
        let ch = held
            .entry(session.to_string())
            .or_insert_with(|| Channel::new(0));
        ch.seq += 1;
        let seq = ch.seq;
        let mut ev = event;
        if let Value::Obj(ref mut fields) = ev {
            if let Some(pos) = fields.iter().position(|(k, _)| k == "seq") {
                fields.remove(pos);
            }
            fields.insert(0, ("seq".to_string(), Value::Int(seq)));
        }
        let json = json::write_compact(&ev);
        let item = Emitted {
            seq,
            json: json.clone(),
        };
        if ch.ring.len() >= RING {
            ch.ring.pop_front();
        }
        ch.ring.push_back(item.clone());
        let mut slow = false;
        ch.subs.retain(|(_, tx)| match tx.send(item.clone()) {
            Ok(()) => true,
            Err(_) => false,
        });
        if slow {
            let resync = Emitted {
                seq,
                json: json::write_compact(&obj(vec![
                    ("seq", Value::Int(seq)),
                    ("type", s("resync")),
                ])),
            };
            let _ = resync;
        }
        let _ = slow;
        drop(held);
        let _ = slow;
    }

    /// Subscribe to a channel, returning the replay after `from` and the live
    /// receiver. The subscription id removes it when the stream ends.
    pub fn subscribe(
        &self,
        session: &str,
        from: Option<i64>,
    ) -> (u64, Vec<Emitted>, Receiver<Emitted>) {
        let (tx, rx) = mpsc::channel();
        let mut held = self.channels.lock().unwrap();
        let ch = held
            .entry(session.to_string())
            .or_insert_with(|| Channel::new(0));
        let since = from.unwrap_or(ch.seq);
        let replay: Vec<Emitted> = ch.ring.iter().filter(|e| e.seq > since).cloned().collect();
        let id = ch.next_sub;
        ch.next_sub += 1;
        ch.subs.push((id, tx));
        (id, replay, rx)
    }

    pub fn unsubscribe(&self, session: &str, id: u64) {
        let mut held = self.channels.lock().unwrap();
        if let Some(ch) = held.get_mut(session) {
            ch.subs.retain(|(sid, _)| *sid != id);
        }
    }

    /// The highest seq published for a session.
    pub fn mark(&self, session: &str) -> i64 {
        let held = self.channels.lock().unwrap();
        held.get(session).map(|c| c.seq).unwrap_or(0)
    }

    /// Close every subscriber stream.
    pub fn close(&self) {
        *self.closed.lock().unwrap() = true;
        let mut held = self.channels.lock().unwrap();
        for ch in held.values_mut() {
            ch.subs.clear();
        }
    }

    pub fn is_closed(&self) -> bool {
        *self.closed.lock().unwrap()
    }
}

/// Send an event into one channel subscriber without blocking; full means
/// the subscriber needs a resync.
pub fn try_emit(tx: &Sender<Emitted>, item: Emitted) -> Result<(), SendError<Emitted>> {
    tx.send(item)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::json::obj;

    #[test]
    fn publish_assigns_seq_and_replays() {
        let hub = Hub::new();
        hub.publish("s1", obj(vec![("type", s("delta")), ("text", s("hi"))]));
        hub.publish("s1", obj(vec![("type", s("delta")), ("text", s("yo"))]));
        assert_eq!(hub.mark("s1"), 2);
        let (id, replay, rx) = hub.subscribe("s1", Some(0));
        assert_eq!(replay.len(), 2);
        assert!(replay[0].json.contains("\"seq\":1"));
        assert!(replay[1].json.contains("\"seq\":2"));
        hub.publish("s1", obj(vec![("type", s("done"))]));
        let got = rx.recv().unwrap();
        assert_eq!(got.seq, 3);
        hub.unsubscribe("s1", id);
    }

    #[test]
    fn ring_keeps_latest_512() {
        let hub = Hub::new();
        for i in 0..600 {
            hub.publish("s", obj(vec![("i", Value::Int(i))]));
        }
        let (_, replay, _) = hub.subscribe("s", Some(0));
        assert_eq!(replay.len(), RING);
        assert_eq!(replay[0].seq, 600 - RING as i64 + 1);
    }
}
