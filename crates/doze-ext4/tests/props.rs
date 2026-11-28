//! Property tests: whatever the options, the writer either refuses them or writes an image the strict reader
//! accepts, and never panics.
#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

mod support;

use doze_ext4::{Error, MAX_CREATED, MAX_SIZE, MIN_SIZE, Options, format};
use proptest::prelude::*;
use support::SparseDisk;
use support::reader::check;

/// Sizes spread evenly over their magnitudes, 64 MiB to 256 GiB, not a multiple of anything; now and then the
/// smallest, and sizes up to a terabyte (the largest have their own tests: they take seconds each to read back).
fn a_size() -> impl Strategy<Value = u64> {
    prop_oneof![
        12 => (26u32..38, 0u64..1 << 20).prop_map(|(bits, fraction)| {
            let base = 1u64 << bits;
            base + (base >> 20) * fraction + fraction % 4096
        }),
        1 => Just(MIN_SIZE),
        1 => (0u64..1 << 28).prop_map(|blocks| blocks * 4096 + MIN_SIZE),
    ]
}

/// Options inside their ranges.
fn valid() -> impl Strategy<Value = Options> {
    let journal = prop_oneof![
        3 => Just(None),
        1 => (1024u32..=300_000).prop_map(Some),
    ];
    let owner = (any::<u32>(), any::<u32>(), 0u16..=0o7777);
    let first = (
        a_size(),
        any::<[u8; 16]>(),
        0..=MAX_CREATED,
        "[a-zA-Z0-9 /._-]{0,16}",
    );
    (first, 0u8..=50, 4096u32..=4 << 20, journal, owner).prop_map(
        |((size, uuid, created, label), reserved, ratio, journal, (uid, gid, mode))| {
            let mut o = Options::new(size, uuid, created);
            o.label = label.into_bytes();
            o.reserved_percent = reserved;
            o.bytes_per_inode = ratio;
            // A journal of at most a quarter of the file system, or the option is one of the refused ones.
            o.journal_blocks = journal.map(|j| j.min((size / 4096 / 4) as u32));
            (o.root_uid, o.root_gid, o.root_mode) = (uid, gid, mode);
            o
        },
    )
}

/// Options with any value at all in every field.
fn any_at_all() -> impl Strategy<Value = Options> {
    let size = prop_oneof![any::<u64>(), 0u64..1 << 28, a_size()];
    let label = proptest::collection::vec(any::<u8>(), 0..20);
    let rest = (
        any::<u8>(),
        any::<u32>(),
        proptest::option::of(any::<u32>()),
        any::<u16>(),
    );
    (size, any::<[u8; 16]>(), any::<u64>(), label, rest).prop_map(
        |(size, uuid, created, label, (reserved, ratio, journal, mode))| {
            let mut o = Options::new(size, uuid, created % (MAX_CREATED * 2));
            o.label = label;
            o.reserved_percent = reserved % 64;
            o.bytes_per_inode = ratio;
            o.journal_blocks = journal;
            o.root_mode = mode;
            o
        },
    )
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn the_reader_accepts_everything_the_writer_makes(o in valid()) {
        let disk = SparseDisk::default();
        match format(&disk, &o) {
            Ok(summary) => {
                let c = check(&disk, &o);
                prop_assert_eq!(summary.blocks, c.sb.blocks);
                prop_assert_eq!(summary.bytes_written, disk.bytes_written());
            }
            // Only when the journal and the inode tables asked for leave no room, and then nothing is written.
            Err(Error::NoRoom) => prop_assert_eq!(disk.writes(), 0),
            Err(other) => prop_assert!(false, "{:?}: {}", o, other),
        }
    }

    #[test]
    fn any_options_at_all_are_refused_or_written(o in any_at_all()) {
        // Sizes past a terabyte are valid but slow to check dozens of times; they have their own tests.
        prop_assume!(o.size_bytes < 1 << 40 || o.size_bytes > MAX_SIZE);
        let disk = SparseDisk::default();
        match format(&disk, &o) {
            Ok(_) => { check(&disk, &o); }
            Err(Error::Options(_) | Error::NoRoom) => prop_assert_eq!(disk.writes(), 0),
            Err(Error::Io(e)) => prop_assert!(false, "{:?}: {}", o, e),
        }
    }

    #[test]
    fn two_runs_are_the_same(o in valid()) {
        prop_assume!(o.size_bytes < 1 << 33);
        let (a, b) = (SparseDisk::default(), SparseDisk::default());
        if format(&a, &o).is_ok() {
            format(&b, &o).unwrap();
            prop_assert_eq!(a.stored(), b.stored());
            prop_assert!(a.stored().iter().all(|n| a.block(*n) == b.block(*n)));
        }
    }
}
