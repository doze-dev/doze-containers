//! The relay's answers that are not the server's own: a slow one, made on a thread of the relay's ([`Tap::slow`]),
//! and UNAVAILABLE for every call when the server could not be had ([`Tap::unavailable`]).

use std::sync::PoisonError;

use super::{Relay, Tap};
use crate::grpc::{Message, frame};
use crate::{Event, Field};

/// A slow answer to make: the server's whole messages on a client's stream.
pub(super) struct Job {
    pub(super) down: u32,
    pub(super) messages: Vec<Message>,
    pub(super) end_stream: bool,
}

impl<T: Tap> Relay<'_, T> {
    pub(super) fn answer(&self, down: u32, whole: Vec<Message>, end_stream: bool) {
        let bytes: Vec<u8> = whole
            .into_iter()
            .flat_map(|m| frame(&self.tap.response(down, m)))
            .collect();
        if !bytes.is_empty() || end_stream {
            self.down.send_data(down, bytes, end_stream);
        }
    }

    /// A slow answer, on the relay's own thread; then what the server sent on that stream meanwhile.
    pub(super) fn slow_job(&self, job: Job) {
        let Job {
            down,
            messages,
            end_stream,
        } = job;
        self.answer(down, messages, end_stream);
        loop {
            let waiting = {
                let mut pairs = self.pairs();
                let Some(waiting) = pairs.deferred.get_mut(&down) else {
                    break;
                };
                if waiting.is_empty() {
                    pairs.deferred.remove(&down);
                    break;
                }
                std::mem::take(waiting)
            };
            for event in waiting {
                let (Event::Headers { stream, .. }
                | Event::Data { stream, .. }
                | Event::Reset { stream, .. }) = event
                else {
                    continue;
                };
                self.server_event(stream, down, event);
            }
        }
        if end_stream {
            self.end_down(down);
        }
    }

    /// The server could not be had: every call open is answered UNAVAILABLE with why, and so is every call the
    /// client opens from now on.
    pub(super) fn fail(&self, why: String) {
        // Said first: a call the client opens while the open ones are answered then answers itself (`opened`).
        *self.failed.lock().unwrap_or_else(PoisonError::into_inner) = Some(why.clone());
        let open: Vec<u32> = self.pairs().up.keys().copied().collect();
        for down in open {
            self.unavailable_once(down, &why);
        }
        self.up.close();
    }

    /// Answers one client call UNAVAILABLE, once, and forgets it.
    pub(super) fn unavailable_once(&self, stream: u32, why: &str) {
        let first = self.pairs().refused.insert(stream);
        if first {
            self.down.send_headers(stream, &unavailable(why), true);
            self.pairs().forget(stream);
            self.tap.ended(stream);
        }
    }

    /// Why the server could not be had, once that is known.
    pub(super) fn failure(&self) -> Option<String> {
        self.failed
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// A client's event after the server could not be had.
    pub(super) fn refuse(&self, event: Event, why: &str) {
        match event {
            // Once per stream: a client may send trailers after its request.
            Event::Headers { stream, .. } => self.unavailable_once(stream, why),
            Event::Data { stream, data, .. } => self.down.release(stream, data.len()),
            Event::Reset { .. } | Event::GoAway { .. } => {}
        }
    }
}

/// gRPC's answer with no body: the call failed, UNAVAILABLE (14), and why.
fn unavailable(why: &str) -> Vec<Field> {
    let mut message = String::with_capacity(why.len());
    for byte in why.bytes() {
        if (0x20..0x7f).contains(&byte) && byte != b'%' {
            message.push(char::from(byte));
        } else {
            message.push_str(&format!("%{byte:02X}"));
        }
    }
    vec![
        Field::new(":status", "200"),
        Field::new("content-type", "application/grpc"),
        Field::new("grpc-status", "14"),
        Field::new("grpc-message", message),
    ]
}
