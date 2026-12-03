//! The engine VM's initramfs: an uncompressed `newc` cpio archive with the agent as `/init` and a `/dev/console`
//! node (the kernel opens it for process 1's standard streams before `/init` runs, so it must be in the archive).
//! Written here, as `spikes/e0-containers/guest-boot/mkinitramfs.py` writes it, byte for byte: no root, no
//! container, no `cpio` tool.

/// One entry: its header (13 hex fields), its name with a NUL, padding to 4, its data, padding to 4.
fn entry(out: &mut Vec<u8>, ino: u32, name: &str, mode: u32, data: &[u8], rdev: (u32, u32)) {
    let size = u32::try_from(data.len()).unwrap_or(u32::MAX);
    let name_len = u32::try_from(name.len() + 1).unwrap_or(u32::MAX);
    let fields = [
        ino, mode, 0, 0, 1, 0, size, 0, 0, rdev.0, rdev.1, name_len, 0,
    ];
    let start = out.len();
    out.extend_from_slice(b"070701");
    for field in fields {
        out.extend_from_slice(format!("{field:08X}").as_bytes());
    }
    out.extend_from_slice(name.as_bytes());
    out.push(0);
    pad(out, start, 4);
    let data_start = out.len();
    out.extend_from_slice(data);
    pad(out, data_start, 4);
}

fn pad(out: &mut Vec<u8>, from: usize, to: usize) {
    while !(out.len() - from).is_multiple_of(to) {
        out.push(0);
    }
}

/// The archive: `dev`, `dev/console` (character device 5:1), `init` (the agent), the trailer, padded to 512.
#[must_use]
pub(crate) fn initramfs(agent: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(agent.len() + 1024);
    entry(&mut out, 1, "dev", 0o040_755, &[], (0, 0));
    entry(&mut out, 2, "dev/console", 0o020_600, &[], (5, 1));
    entry(&mut out, 3, "init", 0o100_755, agent, (0, 0));
    entry(&mut out, 4, "TRAILER!!!", 0, &[], (0, 0));
    pad(&mut out, 0, 512);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_archive_is_newc_with_the_agent_as_init() {
        let archive = initramfs(b"agent");
        assert_eq!(archive.len() % 512, 0);
        // The first header: magic, inode 1, a directory 0755, ..., name length 4 ("dev" and its NUL).
        assert_eq!(archive.get(..22), Some(&b"07070100000001000041ED"[..]));
        assert_eq!(archive.get(94..102), Some(&b"00000004"[..]));
        assert_eq!(archive.get(110..114), Some(&b"dev\0"[..]));
        let at = |needle: &[u8]| archive.windows(needle.len()).position(|w| w == needle);
        // The console node, a character device (020600) 5:1.
        assert!(
            at(b"000021800000000000000000000000010000000000000000000000000000000000000005")
                .is_some()
        );
        // "init" and its NUL, padded to a multiple of 4, then the data.
        let data = at(b"init\0").map(|init| (init + 5).next_multiple_of(4));
        assert_eq!(
            data.and_then(|d| archive.get(d..d + 5)),
            Some(&b"agent"[..])
        );
        assert!(at(b"TRAILER!!!\0").is_some());
    }
}
