//! The images this crate writes against the images real `mke2fs` 1.47.0 wrote for the same options, byte for byte.
//! The golden files are in `tests/fixtures`; its README says how they were made.
#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

mod support;

use doze_ext4::Options;
use support::{BLOCK, GIB, KIB, MIB, TIB, crc32c, le32, le64, make, options};

fn fixture(name: &str) -> Vec<u8> {
    let path = format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

fn with(size: u64, change: impl FnOnce(&mut Options)) -> Options {
    let mut o = options(size);
    change(&mut o);
    o
}

/// The seed the fixtures' `mke2fs` was given (`-E hash_seed=`): ours for the fixtures' UUID.
#[test]
fn the_hash_seed_the_fixtures_were_made_with() {
    let seed = options(64 * MIB).hash_seed();
    let hex: String = seed.iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!(hex, "64dcbfcc9fb76cd88804e7113b005b93");
}

/// Every non-zero block of mke2fs's image is ours, byte for byte, and we write no other block.
fn same_blocks(name: &str, o: &Options) {
    let golden = fixture(name);
    let (disk, _) = make(o);
    let mut theirs = Vec::new();
    for record in golden.chunks(8 + BLOCK) {
        let number = le64(record, 0);
        let ours = disk.block(number);
        if ours[..] != record[8..] {
            let at = ours
                .iter()
                .zip(&record[8..])
                .position(|(a, b)| a != b)
                .unwrap();
            panic!(
                "{name}: block {number} differs at byte {at:#x}: ours {:#04x}, mke2fs {:#04x}",
                ours[at],
                record[8 + at]
            );
        }
        theirs.push(number);
    }
    assert_eq!(disk.stored(), theirs, "{name}: the same blocks are written");
}

/// The same, from a checksum of each block of mke2fs's image (the whole blocks of a terabyte image are megabytes).
fn same_checksums(name: &str, o: &Options) {
    let golden = fixture(name);
    let (disk, _) = make(o);
    let mut theirs = Vec::new();
    for record in golden.chunks(12) {
        let number = le64(record, 0);
        let ours = !crc32c(!0, &disk.block(number));
        assert_eq!(
            ours,
            le32(record, 8),
            "{name}: block {number} differs from mke2fs's"
        );
        theirs.push(number);
    }
    assert_eq!(disk.stored(), theirs, "{name}: the same blocks are written");
}

#[test]
fn sixty_four_mebibytes_is_what_mke2fs_writes() {
    same_blocks("mke2fs-64m.blocks", &options(64 * MIB));
}

#[test]
fn one_gibibyte_is_what_mke2fs_writes() {
    same_blocks("mke2fs-1g.blocks", &options(GIB));
}

#[test]
fn other_sizes_are_what_mke2fs_writes() {
    same_checksums("mke2fs-100m.crcs", &options(100 * MIB));
    same_checksums("mke2fs-8g.crcs", &options(8 * GIB));
    same_checksums("mke2fs-64g.crcs", &options(64 * GIB));
}

#[test]
fn a_terabyte_is_what_mke2fs_writes() {
    // The journal is a gibibyte: eight extents, in a block of their own.
    same_checksums("mke2fs-1t.crcs", &options(TIB));
}

#[test]
fn a_short_last_group_is_left_out_as_mke2fs_leaves_it() {
    same_checksums("mke2fs-1g-short-tail.crcs", &options(1_048_976 * KIB));
}

#[test]
fn other_options_are_what_mke2fs_writes() {
    let journal = with(3_000_000 * KIB, |o| o.journal_blocks = Some(163_840));
    same_checksums("mke2fs-3g-journal-640m.crcs", &journal);
    let small_files = with(34_000_000 * KIB, |o| {
        o.bytes_per_inode = 4096;
        o.reserved_percent = 10;
    });
    same_checksums("mke2fs-32g-small-files-reserve.crcs", &small_files);
}

/// The first megabyte of the 64 MiB fixture, field by field where a field has a name: a failure here says which
/// structure went wrong before the byte comparison above says where.
#[test]
fn the_structures_of_the_golden_image() {
    let golden = fixture("mke2fs-64m.blocks");
    let blocks: Vec<u64> = golden.chunks(8 + BLOCK).map(|r| le64(r, 0)).collect();
    // superblock and descriptors, block bitmap, root, lost+found (4), journal superblock, inode bitmap, inodes
    assert_eq!(blocks, [0, 1, 2, 3, 4, 5, 6, 7, 8, 18, 34]);
    let o = options(64 * MIB);
    let (disk, summary) = make(&o);
    let checked = support::reader::check(&disk, &o);
    assert_eq!(
        (summary.blocks, summary.inodes, summary.free_blocks),
        (16384, 8192, 14839)
    );
    // One group: the journal fills the gaps between the tables, in three extents.
    assert_eq!(
        (
            checked.journal_blocks,
            checked.journal_extents,
            checked.journal_leaf
        ),
        (1024, 3, false)
    );
    // Blocks 0 to 1544 are in use, with no gap.
    assert_eq!(checked.used.first().map(|r| r.0), Some(0));
    assert!(checked.used.windows(2).all(|pair| pair[0].1 == pair[1].0));
    assert_eq!(checked.used.last().map(|r| r.1), Some(1545));
}
