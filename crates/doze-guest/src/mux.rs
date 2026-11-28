//! Standard streams on the control channel: a TEMPORARY framing, for as long as the channel is one console.
//!
//! The guest protocol puts bytes on their own connection, one per [`StreamTicket`](doze_containers_proto::StreamTicket).
//! The first transport is a single virtio console, which has no connections, so until vsock replaces it the
//! streams share the channel with the JSON frames, line by line:
//!
//! ```text
//! {"id":1,"op":"stats"}          a protocol frame: a line that starts with `{`
//! ~o<ticket> <base64>            bytes of a stream: `i` standard input (engine to agent), `o` output, `e` error
//! ~O<ticket>                     that stream ended (`I`, `O`, `E`)
//! anything else                  noise (a kernel message on a shared console): passed over
//! ```
//!
//! A ticket has no space and no control character ([`crate::ids::check_ticket`]), so the first space ends it. The
//! protocol types are untouched: with vsock each ticket becomes a connection and this file is deleted.

/// Which of a process's three streams.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Channel {
    /// Standard input: engine to agent.
    Stdin,
    /// Standard output: agent to engine.
    Stdout,
    /// Standard error: agent to engine.
    Stderr,
}

impl Channel {
    fn letter(self, end: bool) -> u8 {
        let letter = match self {
            Self::Stdin => b'i',
            Self::Stdout => b'o',
            Self::Stderr => b'e',
        };
        if end {
            letter.to_ascii_uppercase()
        } else {
            letter
        }
    }

    fn from_letter(letter: u8) -> Option<(Self, bool)> {
        let channel = match letter.to_ascii_lowercase() {
            b'i' => Self::Stdin,
            b'o' => Self::Stdout,
            b'e' => Self::Stderr,
            _ => return None,
        };
        Some((channel, letter.is_ascii_uppercase()))
    }
}

/// The most stream bytes in one line: its base64 stays far under the protocol's line limit.
pub const CHUNK: usize = 24 * 1024;

/// What one line of the channel is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Line {
    /// A protocol frame, to be decoded as JSON.
    Json(Vec<u8>),
    /// Bytes of a stream.
    Data {
        /// The stream.
        ticket: String,
        /// Which of its three.
        channel: Channel,
        /// The bytes.
        bytes: Vec<u8>,
    },
    /// A stream ended.
    End {
        /// The stream.
        ticket: String,
        /// Which of its three.
        channel: Channel,
    },
    /// Not ours: a kernel message, an empty line, a damaged frame.
    Noise,
}

/// Reads one line (without its newline).
#[must_use]
pub fn classify(line: &[u8]) -> Line {
    match line {
        [b'{', ..] => Line::Json(line.to_vec()),
        [b'~', letter, rest @ ..] => stream_line(*letter, rest).unwrap_or(Line::Noise),
        _ => Line::Noise,
    }
}

fn stream_line(letter: u8, rest: &[u8]) -> Option<Line> {
    let (channel, end) = Channel::from_letter(letter)?;
    let mut parts = rest.splitn(2, |b| *b == b' ');
    let ticket = std::str::from_utf8(parts.next()?).ok()?.to_owned();
    if ticket.is_empty() {
        return None;
    }
    match (end, parts.next()) {
        (true, None) => Some(Line::End { ticket, channel }),
        (false, Some(payload)) => Some(Line::Data {
            ticket,
            channel,
            bytes: unbase64(payload)?,
        }),
        _ => None,
    }
}

/// The lines (newlines included) that carry `bytes`, cut into chunks of at most [`CHUNK`].
#[must_use]
pub fn data_lines(ticket: &str, channel: Channel, bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len() / 3 * 4 + ticket.len() + 8);
    for chunk in bytes.chunks(CHUNK) {
        out.extend_from_slice(&[b'~', channel.letter(false)]);
        out.extend_from_slice(ticket.as_bytes());
        out.push(b' ');
        base64(chunk, &mut out);
        out.push(b'\n');
    }
    out
}

/// The line (newline included) that says a stream ended.
#[must_use]
pub fn end_line(ticket: &str, channel: Channel) -> Vec<u8> {
    let mut out = vec![b'~', channel.letter(true)];
    out.extend_from_slice(ticket.as_bytes());
    out.push(b'\n');
    out
}

const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn sextet(value: u32, shift: u32) -> u8 {
    let at = usize::try_from((value >> shift) & 63).unwrap_or(0);
    ALPHABET.get(at).copied().unwrap_or(b'A')
}

/// Standard base64 with padding, appended to `out`.
pub fn base64(bytes: &[u8], out: &mut Vec<u8>) {
    for group in bytes.chunks(3) {
        let mut value = 0u32;
        for at in 0..3 {
            value = (value << 8) | u32::from(group.get(at).copied().unwrap_or(0));
        }
        out.push(sextet(value, 18));
        out.push(sextet(value, 12));
        out.push(if group.len() > 1 {
            sextet(value, 6)
        } else {
            b'='
        });
        out.push(if group.len() > 2 {
            sextet(value, 0)
        } else {
            b'='
        });
    }
}

fn unsextet(byte: u8) -> Option<u32> {
    Some(u32::from(match byte {
        b'A'..=b'Z' => byte - b'A',
        b'a'..=b'z' => byte - b'a' + 26,
        b'0'..=b'9' => byte - b'0' + 52,
        b'+' => 62,
        b'/' => 63,
        _ => return None,
    }))
}

/// Reads standard base64 with padding; `None` for anything else.
#[must_use]
pub fn unbase64(text: &[u8]) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(4) {
        return None;
    }
    let mut out = Vec::with_capacity(text.len() / 4 * 3);
    let groups = text.len() / 4;
    for (at, group) in text.chunks(4).enumerate() {
        let padding = group.iter().rev().take_while(|b| **b == b'=').count();
        if padding > 2 || (padding > 0 && at + 1 != groups) {
            return None;
        }
        let mut value = 0u32;
        for byte in group.iter().take(4 - padding) {
            value = (value << 6) | unsextet(*byte)?;
        }
        value <<= 6 * u32::try_from(padding).ok()?;
        let bytes = value.to_be_bytes();
        out.extend(bytes.iter().skip(1).take(3 - padding));
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use doze_containers_proto::wire::Decoder;
    use proptest::prelude::*;

    #[test]
    fn base64_matches_the_rfc_vectors() {
        for (plain, coded) in [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            ("foob", "Zm9vYg=="),
            ("fooba", "Zm9vYmE="),
            ("foobar", "Zm9vYmFy"),
        ] {
            let mut out = Vec::new();
            base64(plain.as_bytes(), &mut out);
            assert_eq!(out, coded.as_bytes());
            assert_eq!(unbase64(coded.as_bytes()).unwrap(), plain.as_bytes());
        }
        for bad in ["Zg=", "Z===", "Zg==Zg==", "Zm9$", "====", "Zm9vY"] {
            assert_eq!(unbase64(bad.as_bytes()), None, "{bad}");
        }
    }

    #[test]
    fn lines_are_told_apart() {
        assert_eq!(classify(b"{\"id\":1}"), Line::Json(b"{\"id\":1}".to_vec()));
        assert_eq!(classify(b"[    0.1] virtio_blk: hello"), Line::Noise);
        assert_eq!(classify(b""), Line::Noise);
        assert_eq!(classify(b"~x"), Line::Noise);
        assert_eq!(classify(b"~o"), Line::Noise);
        assert_eq!(classify(b"~o aGk="), Line::Noise);
        assert_eq!(classify(b"~ot1 !!!!"), Line::Noise);
        assert_eq!(classify(b"~Ot1 aGk="), Line::Noise);
        assert_eq!(classify(b"~ot1"), Line::Noise);
        let end = Line::End {
            ticket: "t1".into(),
            channel: Channel::Stderr,
        };
        assert_eq!(classify(b"~Et1"), end);
    }

    /// Every stream's bytes, in order, from a channel's bytes.
    fn read_back(wire: &[u8], cuts: &[usize]) -> Vec<Line> {
        let mut decoder = Decoder::new();
        let mut lines = Vec::new();
        let mut at = 0;
        let mut ends: Vec<usize> = cuts.iter().map(|c| c % (wire.len() + 1)).collect();
        ends.sort_unstable();
        ends.push(wire.len());
        for end in ends {
            decoder.push(&wire[at.min(end)..end], |line| {
                lines.push(classify(line.unwrap()))
            });
            at = end.max(at);
        }
        lines
    }

    #[test]
    fn every_split_point_gives_the_same_lines() {
        let mut wire = Vec::new();
        wire.extend_from_slice(b"{\"id\":7,\"op\":\"stats\"}\n");
        wire.extend(data_lines("tk", Channel::Stdout, b"hello\n\0\xff world"));
        wire.extend_from_slice(b"[ 1.0] a kernel line\n");
        wire.extend(data_lines("tk", Channel::Stderr, b""));
        wire.extend(data_lines("tk", Channel::Stdin, b"x"));
        wire.extend(end_line("tk", Channel::Stdout));
        let whole = read_back(&wire, &[]);
        assert_eq!(whole.len(), 5);
        for cut in 0..=wire.len() {
            assert_eq!(read_back(&wire, &[cut]), whole, "cut at {cut}");
            assert_eq!(read_back(&wire, &[cut, cut + 1]), whole, "cuts at {cut}");
        }
    }

    proptest! {
        #[test]
        fn bytes_survive_any_cutting(payload in proptest::collection::vec(any::<u8>(), 0..70_000), cuts in proptest::collection::vec(any::<usize>(), 0..8)) {
            let mut wire = data_lines("a.b-c_9", Channel::Stdout, &payload);
            wire.extend(end_line("a.b-c_9", Channel::Stdout));
            let mut got = Vec::new();
            let mut ended = 0;
            for line in read_back(&wire, &cuts) {
                match line {
                    Line::Data { ticket, channel, bytes } => {
                        prop_assert_eq!(ticket, "a.b-c_9");
                        prop_assert_eq!(channel, Channel::Stdout);
                        prop_assert!(bytes.len() <= CHUNK);
                        got.extend(bytes);
                    }
                    Line::End { .. } => ended += 1,
                    other => prop_assert!(false, "unexpected {:?}", other),
                }
            }
            prop_assert_eq!(got, payload);
            prop_assert_eq!(ended, 1);
        }

        #[test]
        fn no_line_panics_the_classifier(line in proptest::collection::vec(any::<u8>(), 0..200)) {
            let _ = classify(&line);
            let mut tilde = vec![b'~'];
            tilde.extend(&line);
            let _ = classify(&tilde);
        }

        #[test]
        fn base64_round_trips(bytes in proptest::collection::vec(any::<u8>(), 0..300)) {
            let mut coded = Vec::new();
            base64(&bytes, &mut coded);
            prop_assert_eq!(unbase64(&coded), Some(bytes));
        }
    }
}
