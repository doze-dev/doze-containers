//! What the caller sends, and the bytes to write.

use std::ops::Bound::{Excluded, Unbounded};

use super::{Endpoint, Refused, Role, Sent};
use crate::error::Reason;
use crate::frame;
use crate::hpack::Field;

impl Endpoint {
    /// Opens a stream with its request headers (a client's call). `end_stream` when no body follows.
    ///
    /// # Errors
    /// [`Refused`]: the connection is over, the peer sent GOAWAY, or it has all the streams it allows.
    pub fn open(&mut self, fields: &[Field], end_stream: bool) -> Result<u32, Refused> {
        let full = u32::try_from(self.streams.len()).unwrap_or(u32::MAX) >= self.peer.max_streams;
        let spent = self.next_local > i32::MAX.unsigned_abs();
        if self.role != Role::Client
            || self.failed.is_some()
            || self.peer_went_away
            || self.went_away
            || full
            || spent
        {
            return Err(Refused);
        }
        let id = self.next_local;
        self.next_local += 2;
        let mut stream = self.new_stream();
        stream.local_closed = end_stream;
        self.streams.insert(id, stream);
        self.header_block(id, fields, end_stream);
        Ok(id)
    }

    /// Sends a header block on a stream that exists: a response's headers, or trailers (`end_stream`). Trailers
    /// go out after the DATA queued before them. Answers false, and sends nothing, when the stream is gone or
    /// this end has ended it.
    pub fn send_headers(&mut self, stream: u32, fields: &[Field], end_stream: bool) -> bool {
        let Some(s) = self.streams.get_mut(&stream) else {
            return false;
        };
        if !s.sending() {
            return false;
        }
        if s.out.is_empty() {
            s.local_closed = end_stream;
            self.header_block(stream, fields, end_stream);
            self.drop_if_done(stream);
        } else {
            let mut block = Vec::new();
            self.encoder.encode(fields, &mut block);
            s.trailers = Some(block);
        }
        true
    }

    /// Queues DATA; it is written as the peer's windows open. Answers false, and queues nothing, when the
    /// stream is gone or this end has ended it.
    pub fn send_data(&mut self, stream: u32, data: Vec<u8>, end_stream: bool) -> bool {
        let Some(s) = self.streams.get_mut(&stream) else {
            return false;
        };
        if !s.sending() {
            return false;
        }
        if !data.is_empty() || (end_stream && s.out.is_empty()) {
            s.out.push_back(data);
        }
        s.end_queued = end_stream;
        true
    }

    /// Ends a stream at once with RST_STREAM; what was queued for it is dropped. Nothing happens when it is gone.
    pub fn reset(&mut self, stream: u32, reason: Reason) {
        if self.streams.remove(&stream).is_some() {
            frame::write::rst_stream(&mut self.control, stream, reason);
        }
    }

    /// Says `bytes` of a stream's DATA went on: the peer may send that many more. Told to the peer once half
    /// the stream's window has gathered.
    pub fn release(&mut self, stream: u32, bytes: usize) {
        let Some(s) = self.streams.get_mut(&stream) else {
            return;
        };
        let bytes = u32::try_from(bytes).unwrap_or(u32::MAX);
        s.recv_window = s.recv_window.saturating_add(i64::from(bytes));
        s.recv_unacked = s.recv_unacked.saturating_add(bytes);
        if !s.remote_closed && s.recv_unacked >= self.config.stream_window / 2 {
            frame::write::window_update(
                &mut self.control,
                stream,
                std::mem::take(&mut s.recv_unacked),
            );
        }
    }

    /// Tells the peer no new stream will be taken (GOAWAY); streams that are open go on.
    pub fn go_away(&mut self, reason: Reason) {
        if !std::mem::replace(&mut self.went_away, true) {
            frame::write::go_away(&mut self.control, self.last_peer, reason);
        }
    }

    /// Whether [`Endpoint::write`] would put out anything now.
    #[must_use]
    pub fn wants_write(&self) -> bool {
        !self.control.is_empty() || self.streams.values().any(|s| s.writable(self.send_window))
    }

    /// Appends to `out` what can be written now: every control frame, then DATA of the streams in turn, a
    /// frame each, until about `budget` bytes are in `out` or the windows are shut. Each DATA frame is noted
    /// in `sent`.
    pub fn write(&mut self, out: &mut Vec<u8>, budget: usize, sent: &mut Vec<Sent>) {
        out.append(&mut self.control);
        self.owed = 0;
        if self.failed.is_some() {
            return;
        }
        while out.len() < budget {
            let window = self.send_window;
            let next = self
                .streams
                .range((Excluded(self.cursor), Unbounded))
                .chain(self.streams.range(..=self.cursor))
                .find(|(_, s)| s.writable(window))
                .map(|(id, _)| *id);
            let Some(id) = next else {
                return;
            };
            self.cursor = id;
            self.write_stream(id, out, sent);
        }
    }

    /// One frame of stream `id`: DATA within the windows and the peer's frame size, or its end.
    fn write_stream(&mut self, id: u32, out: &mut Vec<u8>, sent: &mut Vec<Sent>) {
        let Some(s) = self.streams.get_mut(&id) else {
            return;
        };
        let Some(chunk) = s.out.front() else {
            match s.trailers.take() {
                Some(block) => frame::write::headers(out, id, &block, true, self.peer.max_frame),
                None => frame::write::data(out, id, &[], true),
            }
            s.local_closed = true;
            self.drop_if_done(id);
            return;
        };
        let rest = chunk.get(s.out_at..).unwrap_or_default();
        let allowed = usize::try_from(s.send_window.min(self.send_window).max(0)).unwrap_or(0);
        let n = rest.len().min(allowed).min(self.peer.max_frame);
        let last = n == rest.len() && s.out.len() == 1;
        let end = last && s.end_queued && s.trailers.is_none();
        frame::write::data(out, id, rest.get(..n).unwrap_or_default(), end);
        let moved = i64::try_from(n).unwrap_or(0);
        s.send_window -= moved;
        self.send_window -= moved;
        if n == rest.len() {
            s.out.pop_front();
            s.out_at = 0;
        } else {
            s.out_at += n;
        }
        if n > 0 {
            sent.push(Sent {
                stream: id,
                bytes: n,
            });
        }
        if end {
            s.local_closed = true;
            self.drop_if_done(id);
        }
    }

    fn header_block(&mut self, stream: u32, fields: &[Field], end_stream: bool) {
        let mut block = Vec::new();
        self.encoder.encode(fields, &mut block);
        frame::write::headers(
            &mut self.control,
            stream,
            &block,
            end_stream,
            self.peer.max_frame,
        );
    }
}
