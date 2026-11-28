//! The incremental decoders give the same answer however their input is cut.
#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

use doze_dockerapi::stream::{
    ChunkedDecoder, Frame, FrameDecoder, LineDecoder, ProgressMessage, StreamKind, encode_chunk,
    encode_frame, encode_last_chunk,
};

fn mux_wire() -> (Vec<u8>, Vec<Frame>) {
    let frames = vec![
        Frame {
            kind: StreamKind::Stdout,
            payload: b"hello\n".to_vec(),
        },
        Frame {
            kind: StreamKind::Stderr,
            payload: Vec::new(),
        },
        Frame {
            kind: StreamKind::Stderr,
            payload: vec![0xff; 300],
        },
        Frame {
            kind: StreamKind::Stdin,
            payload: b"x".to_vec(),
        },
        Frame {
            kind: StreamKind::SystemErr,
            payload: b"engine went away".to_vec(),
        },
        Frame {
            kind: StreamKind::Stdout,
            payload: Vec::new(),
        },
    ];
    let mut wire = Vec::new();
    for f in &frames {
        encode_frame(f.kind, &f.payload, &mut wire).unwrap();
    }
    (wire, frames)
}

fn decode_mux(pieces: &[&[u8]]) -> Vec<Frame> {
    let mut d = FrameDecoder::new();
    let mut out = Vec::new();
    for piece in pieces {
        d.push(piece, &mut out).unwrap();
    }
    d.finish().unwrap();
    out
}

#[test]
fn mux_at_every_split_point() {
    let (wire, frames) = mux_wire();
    assert_eq!(decode_mux(&[&wire]), frames);
    for cut in 0..=wire.len() {
        assert_eq!(
            decode_mux(&[&wire[..cut], &wire[cut..]]),
            frames,
            "cut at {cut}"
        );
    }
    let bytes: Vec<&[u8]> = wire.chunks(1).collect();
    assert_eq!(decode_mux(&bytes), frames);
    for size in [2, 3, 7, 8, 9, 64] {
        let pieces: Vec<&[u8]> = wire.chunks(size).collect();
        assert_eq!(decode_mux(&pieces), frames, "pieces of {size}");
    }
}

#[test]
fn mux_cut_short_is_truncated_at_every_point() {
    let (wire, frames) = mux_wire();
    let mut boundaries = vec![0];
    for f in &frames {
        boundaries.push(boundaries.last().unwrap() + 8 + f.payload.len());
    }
    for cut in 0..wire.len() {
        let mut d = FrameDecoder::new();
        let mut out = Vec::new();
        d.push(&wire[..cut], &mut out).unwrap();
        assert_eq!(
            d.finish().is_ok(),
            boundaries.contains(&cut),
            "cut at {cut}"
        );
        assert!(out.len() <= frames.len());
        assert_eq!(out[..], frames[..out.len()]);
    }
}

fn chunked_wire() -> (Vec<u8>, Vec<u8>) {
    let parts: [&[u8]; 4] = [b"FROM alpine\n", &[0_u8; 17], b"x", &[b'z'; 4097]];
    let mut wire = Vec::new();
    for p in parts {
        encode_chunk(p, &mut wire);
    }
    encode_last_chunk(&mut wire);
    (wire, parts.concat())
}

fn decode_chunked(pieces: &[&[u8]]) -> (Vec<u8>, usize, bool) {
    let mut d = ChunkedDecoder::new();
    let mut out = Vec::new();
    let mut used = 0;
    for piece in pieces {
        used += d.push(piece, &mut out).unwrap();
    }
    (out, used, d.is_done())
}

#[test]
fn chunked_at_every_split_point() {
    let (wire, body) = chunked_wire();
    for cut in 0..=wire.len() {
        let (out, used, done) = decode_chunked(&[&wire[..cut], &wire[cut..]]);
        assert!(done, "cut at {cut}");
        assert_eq!(used, wire.len());
        assert_eq!(out, body, "cut at {cut}");
    }
    let bytes: Vec<&[u8]> = wire.chunks(1).collect();
    assert_eq!(decode_chunked(&bytes), (body.clone(), wire.len(), true));
    // Before its last byte the body is never done.
    for cut in 0..wire.len() {
        let mut d = ChunkedDecoder::new();
        let mut out = Vec::new();
        assert_eq!(d.push(&wire[..cut], &mut out).unwrap(), cut);
        assert!(!d.is_done(), "cut at {cut}");
        assert!(d.finish().is_err());
        assert!(body.starts_with(&out));
    }
}

#[test]
fn chunked_with_extensions_and_trailers_at_every_split_point() {
    let wire: &[u8] = b"5;name=value\r\nhello\r\n6\n world\r\n0\r\nChecksum: abc\r\nOther: 1\r\n\r\nPOST /next HTTP/1.1\r\n";
    let end = wire.len() - b"POST /next HTTP/1.1\r\n".len();
    for cut in 0..=wire.len() {
        let (out, used, done) = decode_chunked(&[&wire[..cut], &wire[cut..]]);
        assert!(done);
        assert_eq!(out, b"hello world", "cut at {cut}");
        // Bytes after the body are left for the next request.
        assert_eq!(used, end, "cut at {cut}");
    }
}

#[test]
fn progress_lines_at_every_split_point() {
    let messages = vec![
        ProgressMessage::status("Pulling from library/alpine"),
        ProgressMessage::layer_status("9824c27679d3", "Pulling fs layer"),
        ProgressMessage::layer_progress("9824c27679d3", "Downloading", 527, 3_419_706),
        ProgressMessage::stream("Step 1/2 : FROM alpine\n"),
        ProgressMessage::error("no such image \u{2028}\r\n here"),
    ];
    let wire: Vec<u8> = messages.iter().flat_map(ProgressMessage::to_line).collect();
    for cut in 0..=wire.len() {
        let mut d = LineDecoder::new();
        let mut lines = Vec::new();
        d.push(&wire[..cut], &mut lines).unwrap();
        d.push(&wire[cut..], &mut lines).unwrap();
        d.finish(&mut lines);
        let back: Vec<ProgressMessage> = lines
            .iter()
            .map(|l| ProgressMessage::parse_line(l).unwrap())
            .collect();
        assert_eq!(back, messages, "cut at {cut}");
    }
}
