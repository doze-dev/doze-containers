//! Two connections joined stream for stream: what a client opens on one is opened on the other, and what
//! comes back goes back. Bytes a stream's sender may send again are released only when the other side's writer
//! has written them, so a slow reader slows its own stream's writer and nothing else.
//!
//! A stream the caller's [`Tap`] wants is carried as gRPC messages instead of bytes: each whole message, either
//! way, is handed to the tap, and what it returns goes on. Such a stream's bytes are released as they are read
//! (they are held here until a message is whole, at most [`Tap::most`] bytes), so it never waits on the other
//! side's writer.

use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::sync::{Mutex, PoisonError};

use crate::grpc::{Messages, frame};

mod answers;
mod tap;
use crate::io::{Handle, Reader, connection};
use crate::{Config, Event, Field, Reason, Role};
use answers::Job;
pub use tap::{Bytes, Tap};

/// A tapped stream's messages being put together, each way.
struct Tapped {
    up: Messages,
    down: Messages,
}

/// The two streams of each pair, and how many of its directions have ended.
#[derive(Default)]
struct Pairs {
    up: HashMap<u32, u32>,
    down: HashMap<u32, u32>,
    ended: HashMap<u32, u8>,
    tapped: HashMap<u32, Tapped>,
    /// Upstream numbers of tapped streams: their DATA was released when read.
    tapped_up: HashSet<u32>,
    /// Client streams whose server message is being answered slowly ([`Tap::slow`]), with the server's events on
    /// them since: they go on, in order, once it is answered.
    deferred: HashMap<u32, Vec<Event>>,
    /// Client streams answered UNAVAILABLE after the server could not be had.
    refused: HashSet<u32>,
}

impl Pairs {
    /// A direction of the pair (named by its downstream stream) has ended; both have: forget it.
    fn end(&mut self, down: u32) -> bool {
        let ended = self.ended.entry(down).or_default();
        *ended += 1;
        let both = *ended == 2;
        if both {
            self.forget(down);
        }
        both
    }

    fn forget(&mut self, down: u32) {
        self.ended.remove(&down);
        self.tapped.remove(&down);
        self.deferred.remove(&down);
        if let Some(up) = self.up.remove(&down) {
            self.down.remove(&up);
            self.tapped_up.remove(&up);
        }
    }
}

struct Relay<'t, T: Tap> {
    /// To the client: this end is its server.
    down: Handle,
    /// To the server: this end is its client.
    up: Handle,
    pairs: Mutex<Pairs>,
    tap: &'t T,
    /// The slow answers' thread; `None` to stop it.
    slow: Mutex<std::sync::mpsc::Sender<Option<Job>>>,
    /// The server could not be had: why, as every call is answered.
    failed: Mutex<Option<String>>,
}

impl<T: Tap> Relay<'_, T> {
    fn pairs(&self) -> std::sync::MutexGuard<'_, Pairs> {
        self.pairs.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn end_down(&self, down: u32) {
        if self.pairs().end(down) {
            self.tap.ended(down);
        }
    }

    fn reset_both(&self, down: u32, up: Option<u32>, reason: Reason) {
        self.down.reset(down, reason);
        if let Some(up) = up {
            self.up.reset(up, reason);
        }
        self.pairs().forget(down);
        self.tap.ended(down);
    }

    fn opened(&self, stream: u32, fields: &[Field], end_stream: bool) {
        let tapped = self.tap.wants(stream, fields);
        match self.up.open(fields, end_stream) {
            Ok(up) => {
                let mut pairs = self.pairs();
                pairs.up.insert(stream, up);
                pairs.down.insert(up, stream);
                if tapped {
                    let most = self.tap.most();
                    let both = Tapped {
                        up: Messages::new(most),
                        down: Messages::new(most),
                    };
                    pairs.tapped.insert(stream, both);
                    pairs.tapped_up.insert(up);
                }
            }
            Err(_) => match self.failure() {
                Some(why) => return self.unavailable_once(stream, &why),
                None => self.down.reset(stream, Reason::REFUSED_STREAM),
            },
        }
        // The server failed while this call was being opened: `fail` may have looked before it was there.
        if let Some(why) = self.failure() {
            self.unavailable_once(stream, &why);
        }
    }

    fn client_did(&self, event: Event) {
        if let Some(why) = self.failure() {
            return self.refuse(event, &why);
        }
        match event {
            Event::Headers {
                stream,
                fields,
                end_stream,
            } => {
                let known = self.pairs().up.get(&stream).copied();
                match known {
                    Some(up) => drop(self.up.send_headers(up, &fields, true)),
                    None => self.opened(stream, &fields, end_stream),
                }
                if end_stream {
                    self.end_down(stream);
                }
            }
            Event::Data {
                stream,
                data,
                end_stream,
            } => self.client_data(stream, data, end_stream),
            Event::Reset { stream, reason } => {
                let up = self.pairs().up.get(&stream).copied();
                if let Some(up) = up {
                    self.up.reset(up, reason);
                }
                self.pairs().forget(stream);
                self.tap.ended(stream);
            }
            Event::GoAway { .. } => {}
        }
    }

    fn client_data(&self, stream: u32, data: Vec<u8>, end_stream: bool) {
        let (up, mut messages) = {
            let mut pairs = self.pairs();
            let up = pairs.up.get(&stream).copied();
            let mut messages = Vec::new();
            let held = pairs
                .tapped
                .get_mut(&stream)
                .map(|t| t.up.push(&data, &mut messages));
            (up, held.map(|pushed| (pushed, messages)))
        };
        let n = data.len();
        match messages.take() {
            None => {
                if !up.is_some_and(|up| self.up.send_data(up, data, end_stream)) {
                    self.down.release(stream, n);
                }
            }
            Some((Err(_), _)) => return self.reset_both(stream, up, Reason::CANCEL),
            Some((Ok(()), whole)) => {
                self.down.release(stream, n);
                let Some(up) = up else { return };
                let bytes: Vec<u8> = whole
                    .into_iter()
                    .flat_map(|m| frame(&self.tap.request(stream, m)))
                    .collect();
                if !bytes.is_empty() || end_stream {
                    self.up.send_data(up, bytes, end_stream);
                }
            }
        }
        if end_stream {
            self.end_down(stream);
        }
    }

    fn server_did(&self, event: Event) {
        let (Event::Headers { stream, .. }
        | Event::Data { stream, .. }
        | Event::Reset { stream, .. }) = event
        else {
            return;
        };
        let down = {
            let mut pairs = self.pairs();
            let Some(down) = pairs.down.get(&stream).copied() else {
                drop(pairs);
                if let Event::Data { data, .. } = event {
                    self.up.release(stream, data.len());
                }
                return;
            };
            if let Some(waiting) = pairs.deferred.get_mut(&down) {
                waiting.push(event);
                return;
            }
            down
        };
        self.server_event(stream, down, event);
    }

    /// One event of the server's on its stream `stream`, the client's `down`.
    fn server_event(&self, stream: u32, down: u32, event: Event) {
        let ended = match event {
            Event::Headers {
                fields, end_stream, ..
            } => {
                let tapped = end_stream && self.pairs().tapped.contains_key(&down);
                let fields = if tapped {
                    self.tap.trailers(down, fields)
                } else {
                    fields
                };
                self.down.send_headers(down, &fields, end_stream);
                end_stream
            }
            Event::Data {
                data, end_stream, ..
            } => {
                self.server_data(stream, down, data, end_stream);
                end_stream
            }
            Event::Reset { reason, .. } => {
                self.down.reset(down, reason);
                self.pairs().forget(down);
                self.tap.ended(down);
                false
            }
            Event::GoAway { .. } => false,
        };
        if ended {
            self.end_down(down);
        }
    }

    fn server_data(&self, up: u32, down: u32, data: Vec<u8>, end_stream: bool) {
        let messages = {
            let mut pairs = self.pairs();
            let mut messages = Vec::new();
            let held = pairs
                .tapped
                .get_mut(&down)
                .map(|t| t.down.push(&data, &mut messages));
            held.map(|pushed| (pushed, messages))
        };
        let n = data.len();
        match messages {
            None => {
                if !self.down.send_data(down, data, end_stream) {
                    self.up.release(up, n);
                }
            }
            Some((Err(_), _)) => self.reset_both(down, Some(up), Reason::CANCEL),
            Some((Ok(()), whole)) => {
                self.up.release(up, n);
                if !whole.is_empty() && self.tap.slow(down) {
                    self.pairs().deferred.insert(down, Vec::new());
                    let job = Job {
                        down,
                        messages: whole,
                        end_stream,
                    };
                    let sent = self
                        .slow
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .send(Some(job));
                    if sent.is_err() {
                        self.reset_both(down, Some(up), Reason::INTERNAL);
                    }
                    return;
                }
                self.answer(down, whole, end_stream);
            }
        }
    }
}

fn pump<R: Read>(mut reader: Reader<R>, mut each: impl FnMut(Event)) -> String {
    loop {
        match reader.event() {
            Ok(Some(event)) => each(event),
            Ok(None) => return "closed".to_owned(),
            Err(e) => return e.to_string(),
        }
    }
}

/// Relays between a client (`down`) and a server (`up`) until either closes, with `tap` shown the messages of
/// the streams it wants. `shut.0` ends the client side's writes and `shut.1` the server side's, so each peer sees the end. Answers why each side's
/// reading stopped.
pub fn relay<DR, DW, UR, UW, T>(
    down: (DR, DW),
    up: (UR, UW),
    shut: (&(dyn Fn() + Sync), &(dyn Fn() + Sync)),
    tap: &T,
) -> (String, String)
where
    DR: Read + Send,
    DW: Write + Send,
    UR: Read + Send,
    UW: Write + Send,
    T: Tap,
{
    let (down_handle, down_reader) = connection(Role::Server, Config::default(), down.0);
    let (up_handle, up_reader) = connection(Role::Client, Config::default(), up.0);
    let (slow, jobs) = std::sync::mpsc::channel::<Option<Job>>();
    let relay = Relay {
        down: down_handle,
        up: up_handle,
        pairs: Mutex::default(),
        tap,
        slow: Mutex::new(slow),
        failed: Mutex::new(None),
    };
    let relay = &relay;
    let finish = || {
        relay.down.close();
        relay.up.close();
    };
    std::thread::scope(|s| {
        s.spawn(|| {
            let _ = relay.down.run_writer(down.1, |sent| {
                let pairs = relay.pairs();
                let up = pairs.up.get(&sent.stream).copied();
                let tapped = pairs.tapped.contains_key(&sent.stream);
                drop(pairs);
                if let (Some(up), false) = (up, tapped) {
                    relay.up.release(up, sent.bytes);
                }
            });
            (shut.0)();
        });
        s.spawn(|| {
            let _ = relay.up.run_writer(up.1, |sent| {
                let pairs = relay.pairs();
                let down = pairs.down.get(&sent.stream).copied();
                let tapped = pairs.tapped_up.contains(&sent.stream);
                drop(pairs);
                if let (Some(down), false) = (down, tapped) {
                    relay.down.release(down, sent.bytes);
                }
            });
            (shut.1)();
        });
        s.spawn(move || {
            while let Ok(Some(job)) = jobs.recv() {
                relay.slow_job(job);
            }
        });
        let server = s.spawn(|| {
            let why = pump(up_reader, |e| relay.server_did(e));
            match relay.tap.unavailable() {
                Some(reason) => relay.fail(reason),
                None => finish(),
            }
            why
        });
        let client = pump(down_reader, |e| relay.client_did(e));
        finish();
        let _ = relay
            .slow
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .send(None);
        (client, server.join().unwrap_or_default())
    })
}
