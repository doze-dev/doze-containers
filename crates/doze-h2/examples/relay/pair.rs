//! Two connections joined stream for stream: what comes from the client on one goes to the server on the
//! other, and back. Bytes a stream's sender may send again are released only when the other side's writer
//! has written them, so a slow reader slows its own stream's writer and nothing else.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::sync::{Mutex, PoisonError};

use doze_h2::io::{Handle, Reader, connection};
use doze_h2::{Config, Event, Reason, Role};

/// The two streams of each pair, and how many of its directions have ended.
#[derive(Default)]
struct Pairs {
    up: HashMap<u32, u32>,
    down: HashMap<u32, u32>,
    ended: HashMap<u32, u8>,
}

impl Pairs {
    /// A direction of the pair (named by its downstream stream) has ended; both have: forget it.
    fn end(&mut self, down: u32) {
        let ended = self.ended.entry(down).or_default();
        *ended += 1;
        if *ended == 2 {
            self.forget(down);
        }
    }

    fn forget(&mut self, down: u32) {
        self.ended.remove(&down);
        if let Some(up) = self.up.remove(&down) {
            self.down.remove(&up);
        }
    }
}

struct Relay {
    /// To the client: this end is its server.
    down: Handle,
    /// To the server: this end is its client.
    up: Handle,
    pairs: Mutex<Pairs>,
}

impl Relay {
    fn pairs(&self) -> std::sync::MutexGuard<'_, Pairs> {
        self.pairs.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn client_did(&self, event: Event) {
        match event {
            Event::Headers {
                stream,
                fields,
                end_stream,
            } => {
                let known = self.pairs().up.get(&stream).copied();
                match known {
                    Some(up) => drop(self.up.send_headers(up, &fields, true)),
                    None => match self.up.open(&fields, end_stream) {
                        Ok(up) => {
                            let mut pairs = self.pairs();
                            pairs.up.insert(stream, up);
                            pairs.down.insert(up, stream);
                        }
                        Err(_) => return self.down.reset(stream, Reason::REFUSED_STREAM),
                    },
                }
                if end_stream {
                    self.pairs().end(stream);
                }
            }
            Event::Data {
                stream,
                data,
                end_stream,
            } => {
                let up = self.pairs().up.get(&stream).copied();
                let n = data.len();
                if !up.is_some_and(|up| self.up.send_data(up, data, end_stream)) {
                    self.down.release(stream, n);
                }
                if end_stream {
                    self.pairs().end(stream);
                }
            }
            Event::Reset { stream, reason } => {
                if let Some(up) = self.pairs().up.get(&stream).copied() {
                    self.up.reset(up, reason);
                }
                self.pairs().forget(stream);
            }
            Event::GoAway { .. } => {}
        }
    }

    fn server_did(&self, event: Event) {
        let (Event::Headers { stream, .. }
        | Event::Data { stream, .. }
        | Event::Reset { stream, .. }) = event
        else {
            return;
        };
        let Some(down) = self.pairs().down.get(&stream).copied() else {
            if let Event::Data { data, .. } = event {
                self.up.release(stream, data.len());
            }
            return;
        };
        let ended = match event {
            Event::Headers {
                fields, end_stream, ..
            } => {
                self.down.send_headers(down, &fields, end_stream);
                end_stream
            }
            Event::Data {
                data, end_stream, ..
            } => {
                let n = data.len();
                if !self.down.send_data(down, data, end_stream) {
                    self.up.release(stream, n);
                }
                end_stream
            }
            Event::Reset { reason, .. } => {
                self.down.reset(down, reason);
                self.pairs().forget(down);
                false
            }
            Event::GoAway { .. } => false,
        };
        if ended {
            self.pairs().end(down);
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

/// Relays between a client (`down`) and a server (`up`) until either closes. `shut_*` ends a side's writes,
/// so its peer sees the end. Answers why each side's reading stopped.
pub fn relay<DR, DW, UR, UW>(
    down: (DR, DW),
    up: (UR, UW),
    shut_down: impl Fn() + Sync,
    shut_up: impl Fn() + Sync,
) -> (String, String)
where
    DR: Read + Send,
    DW: Write + Send,
    UR: Read + Send,
    UW: Write + Send,
{
    let (down_handle, down_reader) = connection(Role::Server, Config::default(), down.0);
    let (up_handle, up_reader) = connection(Role::Client, Config::default(), up.0);
    let relay = Relay {
        down: down_handle,
        up: up_handle,
        pairs: Mutex::default(),
    };
    let relay = &relay;
    let finish = || {
        relay.down.close();
        relay.up.close();
    };
    std::thread::scope(|s| {
        s.spawn(|| {
            let _ = relay.down.run_writer(down.1, |sent| {
                let up = relay.pairs().up.get(&sent.stream).copied();
                if let Some(up) = up {
                    relay.up.release(up, sent.bytes);
                }
            });
            shut_down();
        });
        s.spawn(|| {
            let _ = relay.up.run_writer(up.1, |sent| {
                let down = relay.pairs().down.get(&sent.stream).copied();
                if let Some(down) = down {
                    relay.down.release(down, sent.bytes);
                }
            });
            shut_up();
        });
        let server = s.spawn(|| {
            let why = pump(up_reader, |e| relay.server_did(e));
            finish();
            why
        });
        let client = pump(down_reader, |e| relay.client_did(e));
        finish();
        (client, server.join().unwrap_or_default())
    })
}
