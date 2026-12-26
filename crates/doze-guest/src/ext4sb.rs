//! The data disk's superblock, read before anything is mounted: is this an ext4 file system the agent knows?
//!
//! The agent never formats and never writes to a disk it does not recognise. The host makes the file system
//! (`doze-ext4`, or `mke2fs` in the tests); the agent reads the 1024 bytes at offset 1024, checks the magic number
//! and the feature flags against the lists below, and only then mounts. Anything else is refused by name, so the
//! person sees "the data disk has the feature encrypt, which this agent does not use" and not a kernel error.
//!
//! The lists are what Linux 6.18 with `CONFIG_EXT4_FS` (and no quota, encryption, verity or Unicode support, as
//! the guest kernel is built) can mount read-write, cut down to what a data disk has any reason to have.
//! The formatter should produce ext4 with a journal (nothing in the guest can run fsck), `extent`, `filetype`
//! (overlayfs needs it), 4096-byte blocks and 256-byte inodes; `guest-boot/mkdata.sh` has the `mke2fs` equivalent.

/// Where the superblock starts on the device, and how much of it is read.
pub const OFFSET: u64 = 1024;
/// The bytes of the superblock that are read.
pub const LENGTH: usize = 1024;

const MAGIC: u16 = 0xEF53;

/// Features that do not stop an older reader. `has_journal` is required: without a journal a power cut can
/// leave the file system needing a full check, which nothing in the guest does.
const COMPAT: &[(u32, &str)] = &[
    (0x0001, "dir_prealloc"),
    (0x0004, "has_journal"),
    (0x0008, "ext_attr"),
    (0x0010, "resize_inode"),
    (0x0020, "dir_index"),
    (0x0200, "sparse_super2"),
    (0x0400, "fast_commit"),
    (0x1000, "orphan_file"),
];

/// Features a reader must understand to mount at all.
const INCOMPAT: &[(u32, &str)] = &[
    (0x0002, "filetype"),
    (0x0004, "needs_recovery"),
    (0x0010, "meta_bg"),
    (0x0040, "extent"),
    (0x0080, "64bit"),
    (0x0200, "flex_bg"),
    (0x0400, "ea_inode"),
    (0x2000, "csum_seed"),
    (0x4000, "large_dir"),
    (0x8000, "inline_data"),
];

/// Features a reader must understand to write.
const RO_COMPAT: &[(u32, &str)] = &[
    (0x0001, "sparse_super"),
    (0x0002, "large_file"),
    (0x0008, "huge_file"),
    (0x0010, "uninit_bg"),
    (0x0020, "dir_nlink"),
    (0x0040, "extra_isize"),
    (0x0400, "metadata_csum"),
    (0x10000, "orphan_present"),
];

/// Names of the well-known features outside the lists, so that a refusal can say which one it met.
const REFUSED: &[(u8, u32, &str)] = &[
    (1, 0x0001, "compression"),
    (1, 0x0008, "journal_dev"),
    (1, 0x0100, "mmp"),
    (1, 0x1000, "dirdata"),
    (1, 0x10000, "encrypt"),
    (1, 0x20000, "casefold"),
    (2, 0x0004, "btree_dir"),
    (2, 0x0100, "quota"),
    (2, 0x0200, "bigalloc"),
    (2, 0x1000, "readonly"),
    (2, 0x2000, "project"),
    (2, 0x8000, "verity"),
];

/// What the agent reads of a superblock.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Superblock {
    /// The block size in bytes.
    pub block_size: u32,
    /// The size of an inode on disk.
    pub inode_size: u16,
    /// The file system's size in bytes.
    pub bytes: u64,
    /// Its label, if it has one.
    pub label: String,
    /// Its UUID, as 32 hex digits.
    pub uuid: String,
    /// Its features, by mke2fs's names.
    pub features: Vec<String>,
    /// Whether it was not unmounted cleanly: the journal will be replayed at mount.
    pub needs_recovery: bool,
    /// When it was last written, in seconds since 1970. A guest with no clock of its own starts at zero; the
    /// agent moves its clock up to this before mounting, so that no inode is ever stamped "deleted at 0" (which
    /// a file system check reads as damage).
    pub written: u64,
}

fn u16_at(bytes: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(bytes.get(at..at + 2)?.try_into().ok()?))
}

fn u32_at(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
}

/// The names of the set bits of one feature word, and the bits no list knows.
fn names(word: u32, known: &[(u32, &str)], which: u8) -> (Vec<String>, Vec<String>) {
    let (mut fine, mut unknown) = (Vec::new(), Vec::new());
    for bit in (0..32).map(|n| 1u32 << n).filter(|bit| word & bit != 0) {
        if let Some((_, name)) = known.iter().find(|(known, _)| *known == bit) {
            fine.push((*name).to_owned());
        } else if let Some((_, _, name)) = REFUSED
            .iter()
            .find(|(w, refused, _)| *w == which && *refused == bit)
        {
            unknown.push((*name).to_owned());
        } else {
            let word_name = ["compat", "incompat", "ro_compat"]
                .get(usize::from(which))
                .copied()
                .unwrap_or("");
            unknown.push(format!("{word_name} bit {bit:#x}"));
        }
    }
    (fine, unknown)
}

/// The features of a superblock by name, and its incompat word; or the refusal, if one of them is not the
/// agent's or a needed one is missing.
fn features(superblock: &[u8]) -> Result<(Vec<String>, u32), String> {
    let short = || "the data disk is too small to hold a file system".to_owned();
    let (compat, incompat, ro_compat) = (
        u32_at(superblock, 0x5C).ok_or_else(short)?,
        u32_at(superblock, 0x60).ok_or_else(short)?,
        u32_at(superblock, 0x64).ok_or_else(short)?,
    );
    let mut features = Vec::new();
    let mut unknown = Vec::new();
    for (word, known, which) in [
        (compat, COMPAT, 0),
        (incompat, INCOMPAT, 1),
        (ro_compat, RO_COMPAT, 2),
    ] {
        // An unknown compat feature stops no reader; the other two words do.
        let (fine, other) = names(word, known, which);
        features.extend(fine);
        if which != 0 {
            unknown.extend(other);
        }
    }
    if !unknown.is_empty() {
        return Err(format!(
            "the data disk's file system has features this agent does not use: {}",
            unknown.join(", ")
        ));
    }
    for needed in ["has_journal", "extent", "filetype"] {
        if !features.iter().any(|f| f == needed) {
            return Err(format!(
                "the data disk's file system lacks the feature {needed}"
            ));
        }
    }
    Ok((features, incompat))
}

/// Reads the superblock (the [`LENGTH`] bytes at [`OFFSET`]) and says whether the agent will mount it.
///
/// # Errors
/// A sentence for the person, naming what is wrong: not ext4 at all (an unformatted disk reads as zeros), a
/// feature the agent does not use, no journal, or a block or inode size it does not expect.
pub fn check(superblock: &[u8]) -> Result<Superblock, String> {
    let short = || "the data disk is too small to hold a file system".to_owned();
    if superblock.len() < LENGTH {
        return Err(short());
    }
    if u16_at(superblock, 0x38) != Some(MAGIC) {
        let blank = superblock.iter().all(|byte| *byte == 0);
        let what = if blank {
            "is not formatted"
        } else {
            "does not hold an ext4 file system"
        };
        return Err(format!(
            "the data disk {what}; the agent never formats a disk, the host does"
        ));
    }
    let (features, incompat) = features(superblock)?;
    let block_size = 1024u32
        .checked_shl(u32_at(superblock, 0x18).ok_or_else(short)?)
        .unwrap_or(0);
    let inode_size = u16_at(superblock, 0x58).ok_or_else(short)?;
    if block_size != 4096 {
        return Err(format!(
            "the data disk's file system has {block_size}-byte blocks; the agent expects 4096"
        ));
    }
    if inode_size < 256 {
        return Err(format!(
            "the data disk's file system has {inode_size}-byte inodes; the agent expects at least 256"
        ));
    }
    let blocks_low = u64::from(u32_at(superblock, 0x04).ok_or_else(short)?);
    let blocks_high = if incompat & 0x80 != 0 {
        u64::from(u32_at(superblock, 0x150).ok_or_else(short)?)
    } else {
        0
    };
    let text = |range: std::ops::Range<usize>| {
        let raw = superblock.get(range).unwrap_or_default();
        String::from_utf8_lossy(raw.split(|b| *b == 0).next().unwrap_or_default()).into_owned()
    };
    let uuid: String = superblock
        .get(0x68..0x78)
        .unwrap_or_default()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    Ok(Superblock {
        block_size,
        inode_size,
        bytes: ((blocks_high << 32) | blocks_low).saturating_mul(u64::from(block_size)),
        label: text(0x78..0x88),
        uuid,
        needs_recovery: incompat & 0x4 != 0,
        written: (u64::from(superblock.get(0x274).copied().unwrap_or(0)) << 32)
            | u64::from(u32_at(superblock, 0x30).unwrap_or(0)),
        features,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A superblock as `mke2fs -t ext4 -O ^resize_inode,metadata_csum,64bit -b 4096 -I 256` writes it, as far
    /// as the fields the agent reads go.
    fn superblock(compat: u32, incompat: u32, ro_compat: u32) -> Vec<u8> {
        let mut block = vec![0u8; LENGTH];
        let mut put = |at: usize, bytes: &[u8]| block[at..at + bytes.len()].copy_from_slice(bytes);
        put(0x04, &(16 * 1024 * 1024u32).to_le_bytes()); // blocks: 64 GiB of 4 KiB
        put(0x18, &2u32.to_le_bytes()); // log2(block size) - 10
        put(0x30, &1_795_890_000u32.to_le_bytes()); // last written
        put(0x38, &MAGIC.to_le_bytes());
        put(0x58, &256u16.to_le_bytes());
        put(0x5C, &compat.to_le_bytes());
        put(0x60, &incompat.to_le_bytes());
        put(0x64, &ro_compat.to_le_bytes());
        put(0x68, &[0xab; 16]);
        put(0x78, b"doze-data");
        block
    }

    const COMPAT_OURS: u32 = 0x4 | 0x8 | 0x20 | 0x1000;
    const INCOMPAT_OURS: u32 = 0x2 | 0x40 | 0x80 | 0x200;
    const RO_OURS: u32 = 0x1 | 0x2 | 0x8 | 0x20 | 0x40 | 0x400;

    #[test]
    fn the_file_system_the_host_makes_is_recognised() {
        let read = check(&superblock(COMPAT_OURS, INCOMPAT_OURS, RO_OURS)).unwrap();
        assert_eq!(
            (read.block_size, read.inode_size, read.bytes),
            (4096, 256, 64 << 30)
        );
        assert_eq!(
            (read.label.as_str(), read.uuid.len(), read.needs_recovery),
            ("doze-data", 32, false)
        );
        assert_eq!(
            read.features,
            [
                "has_journal",
                "ext_attr",
                "dir_index",
                "orphan_file",
                "filetype",
                "extent",
                "64bit",
                "flex_bg",
                "sparse_super",
                "large_file",
                "huge_file",
                "dir_nlink",
                "extra_isize",
                "metadata_csum"
            ]
        );
        assert_eq!(read.written, 1_795_890_000);
        // After a power cut the journal waits to be replayed: that is still our file system.
        let dirty = check(&superblock(
            COMPAT_OURS,
            INCOMPAT_OURS | 0x4,
            RO_OURS | 0x10000,
        ))
        .unwrap();
        assert!(dirty.needs_recovery);
    }

    #[test]
    fn a_disk_the_agent_does_not_know_is_refused_by_name() {
        let refusal = |block: &[u8]| check(block).unwrap_err();
        assert_eq!(
            refusal(&vec![0u8; LENGTH]),
            "the data disk is not formatted; the agent never formats a disk, the host does"
        );
        let mut xfs = vec![0u8; LENGTH];
        xfs[..4].copy_from_slice(b"XFSB");
        assert!(refusal(&xfs).starts_with("the data disk does not hold an ext4 file system"));
        assert_eq!(
            refusal(&[0u8; 100]),
            "the data disk is too small to hold a file system"
        );
        let message = refusal(&superblock(
            COMPAT_OURS,
            INCOMPAT_OURS | 0x10000 | 0x20000,
            RO_OURS | 0x100 | 0x200,
        ));
        assert_eq!(
            message,
            "the data disk's file system has features this agent does not use: encrypt, casefold, quota, bigalloc"
        );
        assert!(
            refusal(&superblock(
                COMPAT_OURS,
                INCOMPAT_OURS | 0x4000_0000,
                RO_OURS
            ))
            .ends_with("incompat bit 0x40000000")
        );
        assert_eq!(
            refusal(&superblock(0x8 | 0x20, INCOMPAT_OURS, RO_OURS)),
            "the data disk's file system lacks the feature has_journal"
        );
        assert_eq!(
            refusal(&superblock(COMPAT_OURS, 0x2 | 0x80, RO_OURS)),
            "the data disk's file system lacks the feature extent"
        );
        // A compat feature the agent has never heard of stops nothing.
        assert!(
            check(&superblock(
                COMPAT_OURS | 0x4000_0000,
                INCOMPAT_OURS,
                RO_OURS
            ))
            .is_ok()
        );
        let mut small_blocks = superblock(COMPAT_OURS, INCOMPAT_OURS, RO_OURS);
        small_blocks[0x18] = 0;
        assert!(refusal(&small_blocks).contains("1024-byte blocks"));
        let mut small_inodes = superblock(COMPAT_OURS, INCOMPAT_OURS, RO_OURS);
        small_inodes[0x58..0x5A].copy_from_slice(&128u16.to_le_bytes());
        assert!(refusal(&small_inodes).contains("128-byte inodes"));
    }

    #[test]
    fn no_bytes_panic_the_reader() {
        for seed in 0..2000u32 {
            let block: Vec<u8> = (0..LENGTH)
                .map(|i| {
                    (seed
                        .wrapping_mul(2_654_435_761)
                        .wrapping_add(i as u32 * 40503)
                        >> 13) as u8
                })
                .collect();
            let mut with_magic = block.clone();
            with_magic[0x38..0x3A].copy_from_slice(&MAGIC.to_le_bytes());
            let _ = check(&block);
            let _ = check(&with_magic);
            let _ = check(&block[..seed as usize % LENGTH]);
        }
    }
}
