//! Shared by the tests: a sparse disk that counts what is written to it, and a reader of ext4 images written apart
//! from the writer (`reader`, `files`), with its own arithmetic and its own CRC32C.
#![allow(
    dead_code,
    unreachable_pub,
    missing_debug_implementations,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing
)]

pub mod files;
pub mod reader;
pub mod superblock;

use std::collections::BTreeMap;
use std::io;
use std::sync::Mutex;

use doze_ext4::{Options, Summary, format};
use doze_fs::fs::FsFile;

pub const BLOCK: usize = 4096;
pub const KIB: u64 = 1 << 10;
pub const MIB: u64 = 1 << 20;
pub const GIB: u64 = 1 << 30;
pub const TIB: u64 = 1 << 40;

pub const UUID: [u8; 16] = [
    0x0f, 0x1e, 0x2d, 0x3c, 0x4b, 0x5a, 0x49, 0x78, 0x86, 0x95, 0xa4, 0xb3, 0xc2, 0xd1, 0xe0, 0xff,
];
pub const CREATED: u64 = 1_700_000_000;

/// The options every fixture was made with, for an image of `size` bytes.
pub fn options(size: u64) -> Options {
    let mut o = Options::new(size, UUID, CREATED);
    o.label = b"doze-data".to_vec();
    o.reserved_percent = 0; // the fixtures were made with -m 0
    o
}

#[derive(Default)]
struct Inner {
    blocks: BTreeMap<u64, Box<[u8; BLOCK]>>,
    len: u64,
    writes: u64,
    bytes_written: u64,
    flushes: u64,
    truncations: Vec<u64>,
}

/// A file that keeps only the blocks written to it, so an image of terabytes takes what was written and no more.
#[derive(Default)]
pub struct SparseDisk(Mutex<Inner>);

impl SparseDisk {
    /// A disk that already holds `garbage` in every block of its first `blocks`: what formatting over a used
    /// image starts from.
    pub fn dirty(blocks: u64, garbage: u8) -> Self {
        let disk = Self::default();
        {
            let mut g = disk.0.lock().unwrap();
            for n in 0..blocks {
                g.blocks.insert(n, Box::new([garbage; BLOCK]));
            }
            g.len = blocks * BLOCK as u64;
        }
        disk
    }

    /// One block; a hole reads as zeros.
    pub fn block(&self, n: u64) -> [u8; BLOCK] {
        self.0
            .lock()
            .unwrap()
            .blocks
            .get(&n)
            .map_or([0; BLOCK], |b| **b)
    }

    pub fn len(&self) -> u64 {
        self.0.lock().unwrap().len
    }

    /// The numbers of the blocks that hold anything, in order.
    pub fn stored(&self) -> Vec<u64> {
        self.0.lock().unwrap().blocks.keys().copied().collect()
    }

    /// Whether nothing was written in `count` blocks from `first`.
    pub fn is_hole(&self, first: u64, count: u64) -> bool {
        self.0
            .lock()
            .unwrap()
            .blocks
            .range(first..first + count)
            .next()
            .is_none()
    }

    pub fn bytes_written(&self) -> u64 {
        self.0.lock().unwrap().bytes_written
    }

    pub fn writes(&self) -> u64 {
        self.0.lock().unwrap().writes
    }

    pub fn flushes(&self) -> u64 {
        self.0.lock().unwrap().flushes
    }

    /// Every length the file was set to, in order.
    pub fn truncations(&self) -> Vec<u64> {
        self.0.lock().unwrap().truncations.clone()
    }
}

impl FsFile for SparseDisk {
    fn read_at(&self, buf: &mut [u8], pos: u64) -> io::Result<usize> {
        let len = self.len();
        let n = (len.saturating_sub(pos) as usize).min(buf.len());
        for (i, byte) in buf[..n].iter_mut().enumerate() {
            let at = pos + i as u64;
            *byte = self.block(at / BLOCK as u64)[(at % BLOCK as u64) as usize];
        }
        Ok(n)
    }

    fn write_all_at(&self, data: &[u8], pos: u64) -> io::Result<()> {
        let mut g = self.0.lock().unwrap();
        g.writes += 1;
        g.bytes_written += data.len() as u64;
        g.len = g.len.max(pos + data.len() as u64);
        let mut at = pos;
        let mut rest = data;
        while !rest.is_empty() {
            let offset = (at % BLOCK as u64) as usize;
            let n = (BLOCK - offset).min(rest.len());
            let block = g
                .blocks
                .entry(at / BLOCK as u64)
                .or_insert_with(|| Box::new([0; BLOCK]));
            block[offset..offset + n].copy_from_slice(&rest[..n]);
            at += n as u64;
            rest = &rest[n..];
        }
        Ok(())
    }

    fn set_len(&self, len: u64) -> io::Result<()> {
        let mut g = self.0.lock().unwrap();
        g.truncations.push(len);
        g.len = len;
        let keep = len.div_ceil(BLOCK as u64);
        g.blocks.retain(|n, _| *n < keep);
        Ok(())
    }

    fn size(&self) -> io::Result<u64> {
        Ok(self.len())
    }

    fn sync_data(&self) -> io::Result<()> {
        self.0.lock().unwrap().flushes += 1;
        Ok(())
    }

    fn modified_ms(&self) -> io::Result<i64> {
        Ok(0)
    }
}

/// Formats a new sparse disk.
pub fn make(options: &Options) -> (SparseDisk, Summary) {
    let disk = SparseDisk::default();
    let summary = format(&disk, options).unwrap();
    (disk, summary)
}

/// CRC32C four bits at a time, from a table of sixteen made on the spot: not the writer's code.
pub fn crc32c(seed: u32, data: &[u8]) -> u32 {
    let mut table = [0u32; 16];
    for (n, slot) in table.iter_mut().enumerate() {
        *slot = (0..4).fold(n as u32, |c, _| {
            if c & 1 == 1 {
                (c >> 1) ^ 0x82F6_3B78
            } else {
                c >> 1
            }
        });
    }
    let mut crc = seed;
    for byte in data {
        crc ^= u32::from(*byte);
        crc = (crc >> 4) ^ table[(crc & 15) as usize];
        crc = (crc >> 4) ^ table[(crc & 15) as usize];
    }
    crc
}

pub fn le16(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes(b[at..at + 2].try_into().unwrap())
}

pub fn le32(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}

pub fn le64(b: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(b[at..at + 8].try_into().unwrap())
}

pub fn be32(b: &[u8], at: usize) -> u32 {
    u32::from_be_bytes(b[at..at + 4].try_into().unwrap())
}

/// Two 32-bit halves kept apart on disk.
pub fn halves(b: &[u8], low: usize, high: usize) -> u64 {
    u64::from(le32(b, low)) | u64::from(le32(b, high)) << 32
}
