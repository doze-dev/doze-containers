//! `mkdisk <path> <size> [label]`: formats a sparse ext4 image on the real disk.
//!
//! `<size>` is bytes, or a number followed by K, M, G or T (powers of 1024). The UUID and the creation time come from
//! `DOZE_EXT4_UUID` (32 hex digits, dashes allowed) and `DOZE_EXT4_TIME` (seconds since the epoch) when set, so that
//! a run can be repeated exactly; otherwise from the clock. `DOZE_EXT4_INODE_RATIO`, `DOZE_EXT4_JOURNAL_BLOCKS`,
//! `DOZE_EXT4_RESERVED`, `DOZE_EXT4_ROOT_UID` and `DOZE_EXT4_ROOT_GID` set the other options. Prints what it made, one
//! `key=value` a line.

use std::env;
use std::path::Path;
use std::process::ExitCode;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use doze_ext4::{Options, format};
use doze_fs::fs::{Fs, RealFs};

fn size(text: &str) -> Option<u64> {
    let (digits, shift) = match text.as_bytes().last()?.to_ascii_uppercase() {
        b'K' => (text.get(..text.len() - 1)?, 10),
        b'M' => (text.get(..text.len() - 1)?, 20),
        b'G' => (text.get(..text.len() - 1)?, 30),
        b'T' => (text.get(..text.len() - 1)?, 40),
        _ => (text, 0),
    };
    digits.parse::<u64>().ok()?.checked_mul(1 << shift)
}

fn uuid(text: &str) -> Option<[u8; 16]> {
    let hex: Vec<u8> = text.bytes().filter(|b| *b != b'-').collect();
    let mut out = [0u8; 16];
    if hex.len() != 32 {
        return None;
    }
    for (byte, pair) in out.iter_mut().zip(hex.chunks(2)) {
        *byte = u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok()?;
    }
    Some(out)
}

fn hex(bytes: &[u8; 16]) -> String {
    let h: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    [0..8, 8..12, 12..16, 16..20, 20..32]
        .map(|r| h.get(r).unwrap_or_default().to_owned())
        .join("-")
}

fn var<T: std::str::FromStr>(name: &str) -> Option<T> {
    env::var(name).ok()?.parse().ok()
}

/// A UUID from the clock when none is given: good enough to tell test images apart, and no more than that.
fn clock_uuid(nanos: u128) -> [u8; 16] {
    let mut out = (nanos ^ (nanos << 64) ^ u128::from(std::process::id())).to_be_bytes();
    if let (Some(version), Some(variant)) = (out.get(6).copied(), out.get(8).copied()) {
        out[6] = (version & 0x0f) | 0x40;
        out[8] = (variant & 0x3f) | 0x80;
    }
    out
}

fn options(args: &[String]) -> Option<Options> {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?;
    let uuid = match env::var("DOZE_EXT4_UUID") {
        Ok(text) => uuid(&text)?,
        Err(_) => clock_uuid(now.as_nanos()),
    };
    let created = var("DOZE_EXT4_TIME").unwrap_or(now.as_secs());
    let mut options = Options::new(size(args.get(2)?)?, uuid, created);
    options.label = args
        .get(3)
        .map(|l| l.clone().into_bytes())
        .unwrap_or_default();
    if let Some(ratio) = var("DOZE_EXT4_INODE_RATIO") {
        options.bytes_per_inode = ratio;
    }
    if let Some(percent) = var("DOZE_EXT4_RESERVED") {
        options.reserved_percent = percent;
    }
    options.journal_blocks = var("DOZE_EXT4_JOURNAL_BLOCKS");
    options.root_uid = var("DOZE_EXT4_ROOT_UID").unwrap_or(0);
    options.root_gid = var("DOZE_EXT4_ROOT_GID").unwrap_or(0);
    Some(options)
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().collect();
    let Some(options) = options(&args) else {
        eprintln!("usage: mkdisk <path> <size>[K|M|G|T] [label]");
        return ExitCode::from(64);
    };
    let path = args.get(1).map(String::as_str).unwrap_or_default();
    let started = Instant::now();
    let made = RealFs
        .open_or_create(Path::new(path))
        .map_err(doze_ext4::Error::from)
        .and_then(|(file, _)| format(&file, &options));
    match made {
        Ok(s) => {
            println!("uuid={}", hex(&options.uuid));
            println!("hash_seed={}", hex(&s.hash_seed));
            println!("created={}", options.created);
            println!("image_bytes={}", s.image_bytes);
            println!("blocks={}", s.blocks);
            println!("block_groups={}", s.block_groups);
            println!("inodes={}", s.inodes);
            println!("free_blocks={}", s.free_blocks);
            println!("journal_blocks={}", s.journal_blocks);
            println!("bytes_written={}", s.bytes_written);
            println!("format_micros={}", started.elapsed().as_micros());
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("mkdisk: {error}");
            ExitCode::FAILURE
        }
    }
}
