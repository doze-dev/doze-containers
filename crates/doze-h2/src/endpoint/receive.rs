//! What the peer sends: bytes cut into frames, and each frame's effect on the connection and its streams.

use super::{Endpoint, Event, MAX_OWED, PREFACE, Partial, Role};
use crate::error::{Error, Fault, Reason};
use crate::frame::{self, DEFAULT_MAX_FRAME, Frame, HEAD_LEN, Head, MAX_MAX_FRAME, MAX_WINDOW};

impl Endpoint {
    /// Takes bytes from the peer, in any cut. Their effects are queued: events for the caller
    /// ([`Endpoint::event`]) and frames for the peer ([`Endpoint::write`]).
    ///
    /// # Errors
    /// The peer broke a rule of the connection: a GOAWAY is queued, and this and every later call fail.
    // fuzz:parser fuzz_endpoint
    pub fn receive(&mut self, bytes: &[u8]) -> Result<(), Error> {
        if let Some(e) = &self.failed {
            return Err(e.clone());
        }
        let mut buf = std::mem::take(&mut self.inbuf);
        buf.extend_from_slice(bytes);
        let mut rest = buf.as_slice();
        let result = self.frames(&mut rest);
        let used = buf.len() - rest.len();
        buf.drain(..used);
        self.inbuf = buf;
        result.inspect_err(|e| {
            self.inbuf.clear();
            if !std::mem::replace(&mut self.went_away, true) {
                frame::write::go_away(&mut self.control, self.last_peer, e.reason);
            }
            self.failed = Some(e.clone());
        })
    }

    fn frames(&mut self, rest: &mut &[u8]) -> Result<(), Error> {
        if self.preface_left > 0 {
            let at = PREFACE.len() - self.preface_left;
            let n = self.preface_left.min(rest.len());
            let (got, after) = rest.split_at_checked(n).unwrap_or_default();
            if PREFACE.get(at..at + n) != Some(got) {
                return Err(Error::protocol("not the HTTP/2 client preface"));
            }
            self.preface_left -= n;
            *rest = after;
        }
        while let Some((head, after)) = rest.split_first_chunk::<HEAD_LEN>() {
            let head = Head::parse(head);
            if head.length > DEFAULT_MAX_FRAME {
                return Err(Error::new(
                    Reason::FRAME_SIZE,
                    "a frame over the size this end allows",
                ));
            }
            let Some((payload, after)) = after.split_at_checked(head.length as usize) else {
                return Ok(());
            };
            *rest = after;
            match self.frame(head, payload) {
                Ok(()) => {}
                Err(Fault::Connection(e)) => return Err(e),
                Err(Fault::Stream { stream, reason }) => self.stream_error(stream, reason),
            }
            if self.owed > MAX_OWED {
                return Err(Error::new(
                    Reason::ENHANCE_YOUR_CALM,
                    "answers owed faster than they are read",
                ));
            }
        }
        Ok(())
    }

    fn frame(&mut self, head: Head, payload: &[u8]) -> Result<(), Fault> {
        let frame = frame::parse(head, payload);
        if std::mem::take(&mut self.first_frame)
            && !matches!(frame, Ok(Frame::Settings { ack: false, .. }))
        {
            return Err(Error::protocol("the first frame is not SETTINGS").into());
        }
        if let Some(partial) = &self.partial {
            // A header block is whole before anything else is sent (RFC 9113, 6.10).
            return match frame? {
                Frame::Continuation {
                    stream,
                    fragment,
                    end_headers,
                } if stream == partial.stream => self.continuation(fragment, end_headers),
                _ => Err(Error::protocol("a header block was cut by another frame").into()),
            };
        }
        match frame? {
            Frame::Data {
                stream,
                data,
                end_stream,
                flow,
            } => self.data(stream, data, end_stream, flow),
            Frame::Headers {
                stream,
                fragment,
                end_stream,
                end_headers,
            } => {
                self.partial = Some(Partial {
                    stream,
                    end_stream,
                    block: Vec::new(),
                });
                self.continuation(fragment, end_headers)
            }
            Frame::Priority { .. } | Frame::Unknown { .. } => Ok(()),
            Frame::RstStream { stream, reason } => {
                if self.streams.remove(&stream).is_some() {
                    self.events.push_back(Event::Reset { stream, reason });
                    return Ok(());
                }
                self.unknown(stream, "RST_STREAM on a stream nobody opened")
            }
            Frame::Settings { ack: true, .. } | Frame::Ping { ack: true, .. } => Ok(()),
            Frame::Settings { entries, .. } => self.settings(&entries),
            Frame::PushPromise { .. } => Err(Error::protocol("PUSH_PROMISE: push is off").into()),
            Frame::Ping { payload, .. } => {
                self.owed += HEAD_LEN + 8;
                frame::write::ping_ack(&mut self.control, payload);
                Ok(())
            }
            Frame::GoAway {
                last_stream,
                reason,
            } => {
                self.went(last_stream, reason);
                Ok(())
            }
            Frame::WindowUpdate { stream, increment } => self.window_update(stream, increment),
            Frame::Continuation { .. } => {
                Err(Error::protocol("CONTINUATION with no header block open").into())
            }
        }
    }

    /// A frame for a stream this end holds nothing for. One that was open once is ignored (frames may still
    /// be on their way to it); one nobody opened ends the connection.
    fn unknown(&self, stream: u32, what: &'static str) -> Result<(), Fault> {
        let peers = (stream % 2 == 1) == (self.role == Role::Server);
        let was_open = if peers {
            stream <= self.last_peer
        } else {
            stream < self.next_local
        };
        match was_open {
            true => Ok(()),
            false => Err(Error::protocol(what).into()),
        }
    }

    /// The peer broke a rule on one stream: it is reset, and the caller is told if it held the stream.
    fn stream_error(&mut self, stream: u32, reason: Reason) {
        self.owed += HEAD_LEN + 4;
        frame::write::rst_stream(&mut self.control, stream, reason);
        if self.streams.remove(&stream).is_some() {
            self.events.push_back(Event::Reset { stream, reason });
        }
    }

    fn continuation(&mut self, fragment: &[u8], end_headers: bool) -> Result<(), Fault> {
        let Some(mut partial) = self.partial.take() else {
            return Ok(());
        };
        if partial.block.len() + fragment.len() > self.config.max_header_bytes {
            return Err(
                Error::new(Reason::ENHANCE_YOUR_CALM, "a header block over the limit").into(),
            );
        }
        if !end_headers {
            partial.block.extend_from_slice(fragment);
            self.partial = Some(partial);
            return Ok(());
        }
        let block = if partial.block.is_empty() {
            fragment
        } else {
            partial.block.extend_from_slice(fragment);
            partial.block.as_slice()
        };
        // Decoded whatever becomes of the stream: the table is the connection's.
        let fields = self
            .decoder
            .decode(block, self.config.max_header_bytes)
            .map_err(|e| Error::new(Reason::COMPRESSION, e.0))?;
        self.headers(partial.stream, fields, partial.end_stream)
    }

    fn headers(
        &mut self,
        stream: u32,
        fields: Vec<crate::hpack::Field>,
        end_stream: bool,
    ) -> Result<(), Fault> {
        if let Some(s) = self.streams.get_mut(&stream) {
            if s.remote_closed {
                return Err(Fault::Stream {
                    stream,
                    reason: Reason::STREAM_CLOSED,
                });
            }
            if self.role == Role::Server && !end_stream {
                // A request's second header block is its trailers, which end it (RFC 9113, 8.1).
                return Err(Fault::Stream {
                    stream,
                    reason: Reason::PROTOCOL,
                });
            }
            s.remote_closed = end_stream;
        } else {
            let opens = self.role == Role::Server && stream % 2 == 1 && stream > self.last_peer;
            if !opens {
                return self.unknown(stream, "HEADERS on a stream that cannot be opened");
            }
            self.last_peer = stream;
            if self.went_away {
                return Ok(());
            }
            if self.streams.len() >= self.config.max_streams as usize {
                return Err(Fault::Stream {
                    stream,
                    reason: Reason::REFUSED_STREAM,
                });
            }
            let mut s = self.new_stream();
            s.remote_closed = end_stream;
            self.streams.insert(stream, s);
        }
        self.events.push_back(Event::Headers {
            stream,
            fields,
            end_stream,
        });
        self.drop_if_done(stream);
        Ok(())
    }

    fn data(&mut self, stream: u32, data: &[u8], end_stream: bool, flow: u32) -> Result<(), Fault> {
        // The connection's window counts every DATA frame, and is given straight back.
        self.recv_window -= i64::from(flow);
        if self.recv_window < 0 {
            return Err(
                Error::new(Reason::FLOW_CONTROL, "DATA over the connection's window").into(),
            );
        }
        self.recv_window += i64::from(flow);
        self.recv_unacked += flow;
        if self.recv_unacked >= self.config.connection_window / 2 {
            self.owed += HEAD_LEN + 4;
            frame::write::window_update(
                &mut self.control,
                0,
                std::mem::take(&mut self.recv_unacked),
            );
        }
        let Some(s) = self.streams.get_mut(&stream) else {
            return self.unknown(stream, "DATA on a stream nobody opened");
        };
        if s.remote_closed {
            return Err(Fault::Stream {
                stream,
                reason: Reason::STREAM_CLOSED,
            });
        }
        s.recv_window -= i64::from(flow);
        if s.recv_window < 0 {
            return Err(Fault::Stream {
                stream,
                reason: Reason::FLOW_CONTROL,
            });
        }
        s.remote_closed = end_stream;
        let padding = (flow as usize).saturating_sub(data.len());
        self.events.push_back(Event::Data {
            stream,
            data: data.to_vec(),
            end_stream,
        });
        // Padding never reaches the caller, so it is released here.
        self.release(stream, padding);
        self.drop_if_done(stream);
        Ok(())
    }

    fn window_update(&mut self, stream: u32, increment: u32) -> Result<(), Fault> {
        if stream == 0 {
            self.send_window += i64::from(increment);
            return match self.send_window > MAX_WINDOW {
                true => Err(Error::new(
                    Reason::FLOW_CONTROL,
                    "the connection's window over 2^31-1",
                )
                .into()),
                false => Ok(()),
            };
        }
        let Some(s) = self.streams.get_mut(&stream) else {
            return self.unknown(stream, "WINDOW_UPDATE on a stream nobody opened");
        };
        s.send_window += i64::from(increment);
        match s.send_window > MAX_WINDOW {
            true => Err(Fault::Stream {
                stream,
                reason: Reason::FLOW_CONTROL,
            }),
            false => Ok(()),
        }
    }

    fn settings(&mut self, entries: &[(u16, u32)]) -> Result<(), Fault> {
        for &(id, value) in entries {
            match id {
                frame::SETTINGS_HEADER_TABLE_SIZE => self.encoder.peer_table_size(value),
                frame::SETTINGS_ENABLE_PUSH
                    if value > 1 || (value == 1 && self.role == Role::Client) =>
                {
                    return Err(Error::protocol("SETTINGS_ENABLE_PUSH that may not be").into());
                }
                frame::SETTINGS_MAX_CONCURRENT_STREAMS => self.peer.max_streams = value,
                frame::SETTINGS_INITIAL_WINDOW_SIZE => self.initial_window(i64::from(value))?,
                frame::SETTINGS_MAX_FRAME_SIZE => {
                    if !(DEFAULT_MAX_FRAME..=MAX_MAX_FRAME).contains(&value) {
                        return Err(Error::protocol("SETTINGS_MAX_FRAME_SIZE out of range").into());
                    }
                    self.peer.max_frame = value as usize;
                }
                _ => {}
            }
        }
        self.owed += HEAD_LEN;
        frame::write::settings_ack(&mut self.control);
        Ok(())
    }

    /// A new initial window moves every open stream's send window by the difference (RFC 9113, 6.9.2).
    fn initial_window(&mut self, value: i64) -> Result<(), Fault> {
        if value > MAX_WINDOW {
            return Err(Error::new(
                Reason::FLOW_CONTROL,
                "SETTINGS_INITIAL_WINDOW_SIZE over 2^31-1",
            )
            .into());
        }
        let delta = value - self.peer.initial_window;
        self.peer.initial_window = value;
        for s in self.streams.values_mut() {
            s.send_window += delta;
            if s.send_window > MAX_WINDOW {
                return Err(
                    Error::new(Reason::FLOW_CONTROL, "a stream's window over 2^31-1").into(),
                );
            }
        }
        Ok(())
    }

    /// The peer's GOAWAY: streams this end opened above `last_stream` were never taken.
    fn went(&mut self, last_stream: u32, reason: Reason) {
        self.peer_went_away = true;
        if self.role == Role::Client {
            let refused: Vec<u32> = self
                .streams
                .range(last_stream.saturating_add(1)..)
                .map(|(id, _)| *id)
                .collect();
            for stream in refused {
                self.streams.remove(&stream);
                self.events.push_back(Event::Reset {
                    stream,
                    reason: Reason::REFUSED_STREAM,
                });
            }
        }
        self.events.push_back(Event::GoAway {
            last_stream,
            reason,
        });
    }
}
