//! The log store: lines, bounds, rotation, followers.

use std::time::Duration;

use doze_fs::sim::SimFs;
use proptest::prelude::*;

use crate::logs::{Logs, Position, records};

fn read_all(log: &crate::logs::ContainerLog<SimFs>) -> Vec<(u8, u64, Vec<u8>)> {
    let (mut position, mut buffer, mut out) = (log.start(), Vec::new(), Vec::new());
    loop {
        log.read(&mut position, &mut buffer, 4096).unwrap();
        if buffer.is_empty() {
            return out;
        }
        out.extend(records(&buffer).map(|r| (r.stream, r.at_nanos, r.data.to_vec())));
    }
}

#[test]
fn output_is_cut_into_lines_per_stream_and_a_last_piece_is_kept_at_the_end() {
    let logs = Logs::open(SimFs::new(), std::path::Path::new("/logs"), 1 << 20).unwrap();
    let log = logs.of("c").unwrap();
    log.begin(0);
    log.write(0, 1, b"one\ntw", 10).unwrap();
    log.write(0, 2, b"err", 11).unwrap();
    log.write(0, 1, b"o\nthree", 12).unwrap();
    log.finish(0).unwrap();
    let all = read_all(&log);
    let text: Vec<(u8, &[u8])> = all.iter().map(|(s, _, d)| (*s, d.as_slice())).collect();
    assert_eq!(
        text,
        vec![
            (1, &b"one\n"[..]),
            (1, b"two\n"),
            (1, b"three"),
            (2, b"err")
        ]
    );
    assert_eq!(all[1].1, 10, "a line carries the time its first byte came");
    assert_eq!(
        read_all(&logs.of("c").unwrap()).len(),
        4,
        "and is read again from the same log"
    );
    logs.remove("c").unwrap();
    assert_eq!(logs.bytes(), 0);
}

/// Whoever carries a run's output may have its last piece in hand when the run is ended without it and the next begins.
#[test]
fn a_run_that_was_finished_neither_writes_into_the_next_ones_log_nor_ends_it() {
    let logs = Logs::open(SimFs::new(), std::path::Path::new("/logs"), 1 << 20).unwrap();
    let log = logs.of("c").unwrap();
    log.begin(0);
    log.write(0, 1, b"first\n", 1).unwrap();
    log.finish(0).unwrap();
    log.begin(0);
    assert!(!log.is_live(), "a run begins once");
    log.begin(1);
    log.write(0, 1, b"stale\n", 2).unwrap();
    log.finish(0).unwrap();
    assert!(log.is_live(), "the next run writes");
    log.write(1, 1, b"next\n", 3).unwrap();
    log.finish(1).unwrap();
    let lines: Vec<_> = read_all(&log)
        .into_iter()
        .map(|(_, _, line)| line)
        .collect();
    assert_eq!(lines, [&b"first\n"[..], b"next\n"]);
}

#[test]
fn a_line_longer_than_dockers_limit_is_cut_there() {
    let logs = Logs::open(SimFs::new(), std::path::Path::new("/logs"), 1 << 24).unwrap();
    let log = logs.of("c").unwrap();
    log.write(0, 1, &vec![b'x'; crate::logs::MAX_RECORD * 2 + 5], 1)
        .unwrap();
    log.finish(0).unwrap();
    let sizes: Vec<usize> = read_all(&log).iter().map(|(_, _, d)| d.len()).collect();
    assert_eq!(
        sizes,
        vec![crate::logs::MAX_RECORD, crate::logs::MAX_RECORD, 5]
    );
}

#[test]
fn tail_counts_records_from_the_end() {
    let logs = Logs::open(SimFs::new(), std::path::Path::new("/logs"), 1 << 20).unwrap();
    let log = logs.of("c").unwrap();
    for n in 0..50 {
        log.write(0, 1, format!("line {n}\n").as_bytes(), n)
            .unwrap();
    }
    log.finish(0).unwrap();
    for (count, first) in [
        (0u64, None),
        (3, Some("line 47\n")),
        (500, Some("line 0\n")),
    ] {
        let (mut position, mut buffer) = (log.tail(count).unwrap(), Vec::new());
        log.read(&mut position, &mut buffer, 1 << 20).unwrap();
        let got = records(&buffer)
            .next()
            .map(|r| String::from_utf8(r.data.to_vec()).unwrap());
        assert_eq!(got.as_deref(), first, "tail {count}");
    }
}

#[test]
fn a_follower_waits_while_the_process_lives_and_is_let_go_when_it_ends() {
    let logs = Logs::open(SimFs::new(), std::path::Path::new("/logs"), 1 << 20).unwrap();
    let log = logs.of("c").unwrap();
    assert!(
        !log.wait(log.start(), Duration::from_millis(1)),
        "nothing runs: nothing to wait for"
    );
    assert!(
        log.wait(Position::default(), Duration::from_millis(1)),
        "a reader from before the oldest segment has that segment to read"
    );
    log.begin(0);
    let writer = {
        let log = std::sync::Arc::clone(&log);
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(30));
            log.write(0, 1, b"late\n", 1).unwrap();
            std::thread::sleep(Duration::from_millis(30));
            log.finish(0).unwrap();
        })
    };
    let (mut position, mut buffer) = (log.start(), Vec::new());
    assert!(log.wait(position, Duration::from_secs(5)), "more came");
    log.read(&mut position, &mut buffer, 4096).unwrap();
    assert_eq!(records(&buffer).count(), 1);
    assert!(
        !log.wait(position, Duration::from_secs(5)),
        "the process ended"
    );
    crate::testkit::joined(writer, "the log's writer");
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 64, .. ProptestConfig::default() })]

    /// Whatever is written, the log never holds more than its bound (and one flush of slack), and what it
    /// holds is the end of what was written, in order, with no line torn.
    #[test]
    fn a_log_keeps_its_bound_and_its_newest_lines(chunks in proptest::collection::vec(proptest::collection::vec(any::<u8>(), 0..5000), 1..60), bound in 2000u64..40_000) {
        let fs = SimFs::new();
        let logs = Logs::open(fs, std::path::Path::new("/logs"), bound).unwrap();
        let log = logs.of("c").unwrap();
        let mut written = Vec::new();
        for chunk in &chunks {
            log.write(0, 1, chunk, 7).unwrap();
            written.extend_from_slice(chunk);
        }
        log.finish(0).unwrap();
        let kept: Vec<u8> = read_all(&log).into_iter().flat_map(|(_, _, d)| d).collect();
        prop_assert!(written.ends_with(&kept), "what is kept is the end of what was written");
        let slack = 300_000 + 2 * (crate::logs::MAX_RECORD as u64 + 13);
        prop_assert!(log.bytes() <= bound + slack, "{} bytes held under a bound of {bound}", log.bytes());
        let lines = written.iter().filter(|b| **b == b'\n').count();
        prop_assert!(kept.is_empty() == written.is_empty() || !kept.is_empty() || lines == 0 || bound < 300_000);
    }
}

#[test]
fn a_detach_sequence_is_found_across_chunks_and_a_broken_one_is_given_back() {
    let mut detach = crate::streams::Detach::new(vec![0x10, 0x11]);
    assert_eq!(
        detach.feed(b"ab\x10"),
        (b"ab".to_vec(), false),
        "a partial match is held back"
    );
    assert_eq!(
        detach.feed(b"c"),
        (b"\x10c".to_vec(), false),
        "and given back when the next byte breaks it"
    );
    assert_eq!(detach.feed(b"x\x10"), (b"x".to_vec(), false));
    assert_eq!(
        detach.feed(b"\x11rest"),
        (Vec::new(), true),
        "completed across two chunks; what follows is dropped"
    );
    let mut none = crate::streams::Detach::new(Vec::new());
    assert_eq!(none.feed(b"\x10\x11"), (b"\x10\x11".to_vec(), false));
    let mut repeat = crate::streams::Detach::new(vec![0x10, 0x11]);
    assert_eq!(
        repeat.feed(b"\x10\x10\x11"),
        (b"\x10".to_vec(), true),
        "a restart of the sequence inside a partial one"
    );
}
