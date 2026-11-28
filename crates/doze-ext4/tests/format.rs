//! Images formatted on a sparse disk and on the simulated disk, read back by a separate, strict reader
//! (tests/support/reader.rs, files.rs).
#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

mod support;

use std::path::Path;

use doze_ext4::{Error, MAX_CREATED, MAX_SIZE, MIN_SIZE, Options, format};
use doze_fs::fs::{Fs, FsFile};
use doze_fs::sim::{Failure, Op, SimFs};
use support::reader::{Checked, check};
use support::{BLOCK, GIB, KIB, MIB, SparseDisk, TIB, make, options};

fn checked(o: &Options) -> Checked {
    let (disk, summary) = make(o);
    let c = check(&disk, o);
    assert_eq!(summary.image_bytes, disk.len());
    assert_eq!(
        (summary.blocks, summary.block_groups),
        (c.sb.blocks, c.sb.groups)
    );
    assert_eq!(
        (summary.inodes, summary.free_inodes),
        (c.sb.inodes, c.sb.free_inodes)
    );
    assert_eq!(
        (summary.free_blocks, summary.journal_blocks),
        (c.sb.free_blocks, c.journal_blocks)
    );
    assert_eq!(summary.bytes_written, disk.bytes_written());
    assert_eq!(summary.hash_seed, o.hash_seed());
    assert_eq!(disk.flushes(), 1, "flushed once, at the end");
    assert_eq!(
        disk.truncations(),
        [0, summary.image_bytes],
        "emptied, then given its length"
    );
    c
}

#[test]
fn a_table_of_sizes() {
    // size, groups, inodes per group, journal blocks
    let table = [
        (64 * MIB, 1, 8192, 1024),
        (100 * MIB, 1, 12800, 1024),
        (128 * MIB, 1, 16384, 4096),
        (GIB, 8, 16384, 8192),
        (8 * GIB, 64, 16384, 16384),
        (64 * GIB, 512, 16384, 131_072),
        (TIB, 8192, 16384, 262_144),
    ];
    for (size, groups, per_group, journal) in table {
        let c = checked(&options(size));
        assert_eq!(c.sb.blocks, size / 4096, "{size}");
        assert_eq!(
            (c.sb.groups, c.sb.inodes_per_group, c.journal_blocks),
            (groups, per_group, journal),
            "{size}"
        );
    }
}

#[test]
fn sizes_that_are_not_whole_groups() {
    // A size that is not a whole number of blocks is rounded down.
    let c = checked(&options(64 * MIB + 4095));
    assert_eq!(c.sb.blocks, 16384);
    let c = checked(&options(64 * MIB + 4096));
    assert_eq!(c.sb.blocks, 16385);
    // 1 GiB and 100 blocks: the ninth group could not hold its own inode table, so it is left out, and the image
    // keeps the size asked for.
    let o = options(GIB + 100 * 4096);
    let (disk, summary) = make(&o);
    let c = check(&disk, &o);
    assert_eq!((c.sb.blocks, c.sb.groups), (262_144, 8));
    assert_eq!(summary.image_bytes, GIB + 100 * 4096);
    assert_eq!(
        c.sb.inodes_per_group, 16400,
        "the inodes were counted for the size asked for"
    );
    // A last group with room for its tables and 50 blocks stays, and its bitmap is padded.
    let c = checked(&options(GIB + 1100 * 4096));
    assert_eq!((c.sb.blocks, c.sb.groups), (262_144 + 1100, 9));
    assert_eq!(
        c.groups[8].free_blocks, 1100,
        "its tables are in the flex group's first group"
    );
    for odd in [
        200_000 * KIB,
        300_001 * KIB,
        5 * GIB + 12345 * 4096,
        70 * GIB + 7 * MIB,
    ] {
        checked(&options(odd));
    }
}

#[test]
fn the_largest_and_the_smallest() {
    let c = checked(&options(MIN_SIZE));
    assert_eq!(c.sb.groups, 1);
    // 16 TiB is 2^32 blocks: the count's low half is zero.
    let c = checked(&options(MAX_SIZE));
    assert_eq!(
        (c.sb.blocks, c.sb.groups, c.sb.desc_blocks),
        (1 << 32, 131_072, 2048)
    );
    assert_eq!(c.sb.inodes, 131_072 * 16384);
    assert!(c.journal_leaf);
}

#[test]
fn every_option() {
    let mut o = options(3 * GIB);
    o.label = b"sixteen bytes ok".to_vec();
    o.reserved_percent = 5;
    o.bytes_per_inode = 4096;
    o.journal_blocks = Some(1024);
    o.root_uid = 100_000;
    o.root_gid = 70_000;
    o.root_mode = 0o1777;
    let c = checked(&o);
    assert_eq!((c.sb.inodes_per_group, c.journal_blocks), (32768, 1024));
    assert_eq!(c.sb.reserved_blocks, 3 * 262_144 * 5 / 100);
    o.label.clear();
    o.bytes_per_inode = 4 << 20;
    o.reserved_percent = 50;
    let c = checked(&o);
    assert_eq!(c.sb.inodes_per_group, 32, "768 inodes over 24 groups");
    // A journal of five extents needs a block for its extent tree; one of four does not.
    o.journal_blocks = Some(4 * 32768);
    assert!(!checked(&o).journal_leaf);
    o.journal_blocks = Some(4 * 32768 + 1);
    let c = checked(&o);
    assert_eq!((c.journal_extents, c.journal_leaf), (5, true));
}

#[test]
fn times_after_2038() {
    for created in [
        0,
        1,
        i32::MAX as u64,
        1 << 31,
        u32::MAX as u64,
        1 << 32,
        6 << 30,
        MAX_CREATED,
    ] {
        let mut o = options(64 * MIB);
        o.created = created;
        checked(&o);
    }
}

#[test]
fn the_same_options_give_the_same_bytes() {
    let o = options(8 * GIB);
    let (a, _) = make(&o);
    let (b, _) = make(&o);
    assert_eq!(a.stored(), b.stored());
    assert!(a.stored().iter().all(|n| a.block(*n) == b.block(*n)));
    let mut other = o.clone();
    other.uuid[0] ^= 1;
    let (c, _) = make(&other);
    assert_eq!(a.stored(), c.stored(), "a UUID moves nothing");
    assert_ne!(a.block(0), c.block(0));
}

#[test]
fn a_used_image_is_emptied_first() {
    let o = options(64 * MIB);
    let (fresh, _) = make(&o);
    let used = SparseDisk::dirty(40_000, 0xA5); // longer than the new file system, and full of something
    format(&used, &o).unwrap();
    check(&used, &o);
    assert_eq!(used.stored(), fresh.stored());
    assert!(
        fresh
            .stored()
            .iter()
            .all(|n| fresh.block(*n) == used.block(*n))
    );
}

/// The image must stay tiny on the host's disk: for 64 GiB, less than a megabyte plus the journal's own blocks.
#[test]
fn a_64_gib_image_is_under_a_megabyte() {
    let o = options(64 * GIB);
    let (disk, summary) = make(&o);
    let c = check(&disk, &o);
    let journal_own = (1 + u64::from(c.journal_leaf)) * BLOCK as u64;
    assert!(
        disk.bytes_written() < MIB + journal_own,
        "{} bytes written",
        disk.bytes_written()
    );
    assert_eq!(
        disk.bytes_written(),
        619_520,
        "605 KiB: NOTES.md says what they are"
    );
    assert_eq!(
        disk.stored().len(),
        161,
        "in 161 blocks, none written twice"
    );
    assert_eq!(summary.bytes_written, disk.bytes_written());
    assert_eq!(
        disk.writes(),
        70,
        "44 blocks, 13 copies of the descriptors, 13 superblocks"
    );
}

fn on_sim(o: &Options) -> (SimFs, Result<doze_ext4::Summary, Error>) {
    let fs = SimFs::new();
    let (file, _) = fs.open_or_create(Path::new("/data.img")).unwrap();
    let made = format(&file, o);
    (fs, made)
}

#[test]
fn the_simulated_disk_holds_the_same_image() {
    let o = options(64 * MIB);
    let (fs, made) = on_sim(&o);
    let summary = made.unwrap();
    let path = Path::new("/data.img");
    let bytes = fs.contents(path).unwrap();
    assert_eq!(bytes.len() as u64, summary.image_bytes);
    assert_eq!(
        fs.durable_contents(path).unwrap(),
        bytes,
        "the image is flushed"
    );
    assert_eq!((fs.count(Op::Truncate), fs.count(Op::Fsync)), (2, 1));
    // Nine blocks, the descriptors and the superblock: 11 writes, of 10 * 4096 + 1024 bytes.
    assert_eq!(fs.count(Op::Write), 11);
    assert_eq!(summary.bytes_written, 10 * 4096 + 1024);
    let (sparse, _) = make(&o);
    let copy = SparseDisk::default();
    copy.set_len(bytes.len() as u64).unwrap();
    for (n, block) in bytes.chunks(BLOCK).enumerate() {
        assert_eq!(block, sparse.block(n as u64), "block {n}");
        if block.iter().any(|b| *b != 0) {
            copy.write_all_at(block, (n * BLOCK) as u64).unwrap();
        }
    }
    check(&copy, &o);
}

#[test]
fn a_disk_failure_at_any_operation_is_an_error() {
    let o = options(64 * MIB);
    let (fs, made) = on_sim(&o);
    made.unwrap();
    let operations = fs.ops();
    assert_eq!(
        operations,
        1 + 2 + 11 + 1,
        "create, two lengths, eleven writes, a flush"
    );
    for failure in [Failure::Io, Failure::Full] {
        // Of the 15 operations the first was the test's own, creating the file: format's are 14, the flush last.
        for nth in 1..operations {
            let fs = SimFs::new();
            let (file, _) = fs.open_or_create(Path::new("/data.img")).unwrap();
            fs.fail_any(nth, failure);
            let got = format(&file, &o);
            assert!(matches!(got, Err(Error::Io(_))), "operation {nth}: {got:?}");
            // The superblock is written last: an image that failed before that is not taken for a file system.
            let bytes = fs.contents(Path::new("/data.img")).unwrap();
            let magic = bytes.get(1024 + 0x38..1024 + 0x3A);
            assert!(
                nth == 14 || magic != Some(&[0x53, 0xEF][..]),
                "operation {nth} left a superblock"
            );
        }
    }
    // Stopped dead part-way: the same.
    let fs = SimFs::new();
    let (file, _) = fs.open_or_create(Path::new("/data.img")).unwrap();
    fs.halt_after(5);
    assert!(matches!(format(&file, &o), Err(Error::Io(_))));
}

#[test]
fn options_out_of_range_touch_nothing() {
    let bad: [fn(&mut Options); 8] = [
        |o| o.size_bytes = MIN_SIZE - 1,
        |o| o.size_bytes = MAX_SIZE + 4096,
        |o| o.label = b"seventeen bytes!!".to_vec(),
        |o| o.reserved_percent = 51,
        |o| o.bytes_per_inode = 1024,
        |o| o.journal_blocks = Some(1000),
        |o| o.journal_blocks = Some(5000), // more than a quarter of 64 MiB
        |o| o.root_mode = 0o40755,
    ];
    for change in bad {
        let mut o = options(64 * MIB);
        change(&mut o);
        let disk = SparseDisk::dirty(3, 7);
        let got = format(&disk, &o);
        assert!(matches!(got, Err(Error::Options(_))), "{o:?}: {got:?}");
        assert!(got.unwrap_err().to_string().starts_with("cannot format: "));
        assert_eq!(
            (disk.writes(), disk.truncations().len(), disk.stored().len()),
            (0, 0, 3),
            "{o:?}"
        );
    }
}
