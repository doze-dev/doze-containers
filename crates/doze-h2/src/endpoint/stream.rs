//! One stream's state at this end.

use std::collections::VecDeque;

#[derive(Debug)]
pub(super) struct Stream {
    /// DATA this end may still send.
    pub(super) send_window: i64,
    /// DATA the peer may still send.
    pub(super) recv_window: i64,
    /// Released by the caller and not yet told to the peer.
    pub(super) recv_unacked: u32,
    /// DATA waiting for the peer's windows, in order; `out_at` bytes of the first chunk are gone already.
    pub(super) out: VecDeque<Vec<u8>>,
    pub(super) out_at: usize,
    /// END_STREAM goes out with the last of `out`.
    pub(super) end_queued: bool,
    /// A trailer block, coded, that goes out after `out` and ends the stream.
    pub(super) trailers: Option<Vec<u8>>,
    /// This end has written END_STREAM.
    pub(super) local_closed: bool,
    /// The peer has sent END_STREAM.
    pub(super) remote_closed: bool,
}

impl Stream {
    pub(super) fn new(send_window: i64, recv_window: i64) -> Stream {
        Stream {
            send_window,
            recv_window,
            recv_unacked: 0,
            out: VecDeque::new(),
            out_at: 0,
            end_queued: false,
            trailers: None,
            local_closed: false,
            remote_closed: false,
        }
    }

    /// Whether this end is still to say anything on the stream.
    pub(super) fn sending(&self) -> bool {
        !self.local_closed && !self.end_queued && self.trailers.is_none()
    }

    /// Whether a frame of this stream can be written now, the connection's window being `connection`.
    pub(super) fn writable(&self, connection: i64) -> bool {
        if self.local_closed {
            return false;
        }
        match self.out.front() {
            // An empty chunk carries nothing a window could hold back.
            Some(chunk) => chunk.len() == self.out_at || (self.send_window > 0 && connection > 0),
            None => self.end_queued || self.trailers.is_some(),
        }
    }
}
