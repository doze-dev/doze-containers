#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use std::io::Cursor;

use proptest::prelude::*;

use super::*;

fn decode_all(decoder: &mut Decoder, bytes: &[u8]) -> Result<Vec<Vec<u8>>, Malformed> {
    let mut got = Vec::new();
    decoder.push(bytes, |d| got.push(d.to_vec())).map(|()| got)
}

#[test]
fn a_frame_is_the_length_in_two_bytes_then_the_datagram() {
    let mut out = Vec::new();
    encode(b"abc", &mut out).unwrap();
    assert_eq!(out, [0, 3, b'a', b'b', b'c']);
    encode(&[], &mut out).unwrap();
    assert_eq!(out, [0, 3, b'a', b'b', b'c', 0, 0]);
    assert_eq!(header(513).unwrap(), [2, 1]);
    assert_eq!(header(MAX).unwrap(), [0xff, 0xe3]);
}

#[test]
fn the_longest_datagram_goes_and_one_byte_more_is_refused_with_nothing_written() {
    let mut out = vec![9];
    encode(&vec![7; MAX], &mut out).unwrap();
    assert_eq!(out.len(), 1 + HEADER + MAX);
    let mut out = vec![9];
    assert_eq!(encode(&vec![7; MAX + 1], &mut out), Err(TooLong(MAX + 1)));
    assert_eq!(encode(&vec![7; 70_000], &mut out), Err(TooLong(70_000)));
    assert_eq!(out, [9]);
}

#[test]
fn an_empty_datagram_is_a_datagram() {
    let mut decoder = Decoder::new();
    let got = decode_all(&mut decoder, &[0, 0, 0, 1, 5, 0, 0]).unwrap();
    assert_eq!(got, [vec![], vec![5], vec![]]);
    assert_eq!(decoder.pending(), 0);
}

#[test]
fn a_frame_cut_anywhere_waits_for_its_rest() {
    let mut decoder = Decoder::new();
    assert!(decode_all(&mut decoder, &[0]).unwrap().is_empty());
    assert_eq!(decoder.pending(), 1);
    assert!(decode_all(&mut decoder, &[2, b'h']).unwrap().is_empty());
    assert_eq!(decoder.pending(), 3);
    assert_eq!(decode_all(&mut decoder, b"i\0").unwrap(), [b"hi".to_vec()]);
    // The stream ending here loses the frame that had begun: one byte of a header is held and never given.
    assert_eq!(decoder.pending(), 1);
}

#[test]
fn a_length_above_the_maximum_ends_the_stream_after_what_came_before_it() {
    for bad in [MAX + 1, 65_535] {
        let mut bytes = vec![0, 1, b'a'];
        bytes.extend_from_slice(&u16::try_from(bad).unwrap().to_be_bytes());
        bytes.extend_from_slice(&[0, 1, b'b']);
        let mut decoder = Decoder::new();
        let mut got = Vec::new();
        let outcome = decoder.push(&bytes, |d| got.push(d.to_vec()));
        assert_eq!(outcome, Err(Malformed(bad)));
        assert_eq!(got, [b"a".to_vec()]);
        // And it stays ended: a well-formed frame after it is not believed.
        assert_eq!(decode_all(&mut decoder, &[0, 1, b'c']), Err(Malformed(bad)));
        assert_eq!(decoder.pending(), 0);
    }
    // The header alone is enough to refuse: the agent does not wait for 65,535 bytes first.
    let mut decoder = Decoder::new();
    assert_eq!(
        decode_all(&mut decoder, &[0xff, 0xe4]),
        Err(Malformed(MAX + 1))
    );
}

#[test]
fn a_framed_stream_sends_and_receives_whole_datagrams() {
    let mut framed = Framed::new(Cursor::new(Vec::new()));
    framed.send(b"one").unwrap();
    framed.send(&[]).unwrap();
    framed.send(&vec![3; MAX]).unwrap();
    let refused = framed.send(&vec![3; MAX + 1]).unwrap_err();
    assert_eq!(refused.kind(), std::io::ErrorKind::InvalidInput);
    let written = framed.stream().get_ref().clone();
    assert_eq!(written.len(), 3 * HEADER + 3 + MAX);
    let mut framed = Framed::new(Cursor::new(written));
    assert_eq!(framed.recv().unwrap().unwrap(), b"one");
    assert_eq!(framed.recv().unwrap().unwrap(), b"");
    assert_eq!(framed.recv().unwrap().unwrap(), vec![3; MAX]);
    assert!(framed.recv().unwrap().is_none());
    let mut framed = Framed::new(Cursor::new(vec![0xff, 0xff, 1]));
    assert_eq!(
        framed.recv().unwrap_err().kind(),
        std::io::ErrorKind::InvalidData
    );
}

fn datagrams() -> impl Strategy<Value = Vec<Vec<u8>>> {
    let one = prop_oneof![
        8 => proptest::collection::vec(any::<u8>(), 0..40),
        2 => proptest::collection::vec(any::<u8>(), 250..2000),
        1 => (65_000..=MAX, any::<u8>()).prop_map(|(length, byte)| vec![byte; length]),
    ];
    proptest::collection::vec(one, 0..12)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(200))]

    /// Whatever the datagrams and wherever the stream is cut, the same datagrams come out, in order, with
    /// their boundaries.
    #[test]
    fn any_split_of_the_stream_gives_the_same_datagrams(
        sent in datagrams(),
        cuts in proptest::collection::vec(any::<prop::sample::Index>(), 0..40),
    ) {
        let mut stream = Vec::new();
        for datagram in &sent {
            encode(datagram, &mut stream).unwrap();
        }
        let mut at: Vec<usize> = cuts.iter().map(|c| c.index(stream.len() + 1)).collect();
        at.extend([0, stream.len()]);
        at.sort_unstable();
        let mut decoder = Decoder::new();
        let mut got = Vec::new();
        for pair in at.windows(2) {
            decoder.push(&stream[pair[0]..pair[1]], |d| got.push(d.to_vec())).unwrap();
        }
        prop_assert_eq!(decoder.pending(), 0);
        prop_assert_eq!(got, sent);
    }

    /// Byte by byte is one of those splits, and the one most likely to find an off-by-one.
    #[test]
    fn one_byte_at_a_time(sent in proptest::collection::vec(proptest::collection::vec(any::<u8>(), 0..300), 0..8)) {
        let mut stream = Vec::new();
        for datagram in &sent {
            encode(datagram, &mut stream).unwrap();
        }
        let mut decoder = Decoder::new();
        let mut got = Vec::new();
        for byte in &stream {
            decoder.push(std::slice::from_ref(byte), |d| got.push(d.to_vec())).unwrap();
        }
        prop_assert_eq!(got, sent);
    }

    /// Any bytes at all: the decoder never panics, never gives a datagram above the maximum, and accounts for
    /// every byte it was given until it refuses.
    #[test]
    fn arbitrary_bytes_are_safe(bytes in proptest::collection::vec(any::<u8>(), 0..5000), cut in any::<prop::sample::Index>()) {
        let cut = cut.index(bytes.len() + 1);
        let mut decoder = Decoder::new();
        let (mut given, mut frames) = (0usize, 0usize);
        let mut count = |d: &[u8]| { assert!(d.len() <= MAX); given += d.len(); frames += 1; };
        let first = decoder.push(&bytes[..cut], &mut count);
        let second = decoder.push(&bytes[cut..], &mut count);
        if first.is_ok() && second.is_ok() {
            prop_assert_eq!(given + frames * HEADER + decoder.pending(), bytes.len());
        } else {
            prop_assert_eq!(decoder.pending(), 0);
        }
    }
}
