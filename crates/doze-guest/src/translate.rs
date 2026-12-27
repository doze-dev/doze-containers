//! Images for another architecture: the line that makes Rosetta the kernel's interpreter for x86-64 programs,
//! and what the kernel says about it afterwards.
//!
//! On an Apple silicon Mac the host can share Rosetta's Linux translator into the VM (a virtio-fs share; the
//! agent mounts it at [`MOUNT`]). Registered with `binfmt_misc`, the kernel then starts it for every x86-64 ELF
//! file any process executes, in any container: the `F` flag makes the kernel open the translator once, at
//! registration, so it needs no path inside a container's root.
//!
//! **What the kernel sees of a translated program is an arm64 process.** The translator is an arm64 program
//! that reads the x86-64 one and makes arm64 system calls on its behalf, so the system-call filter of an
//! x86-64 container is the arm64 one (`seccomp::Arch::host`), and so are its capabilities, device rules and
//! cgroup. A filter that answers by architecture shows it (`doze-guest --seccomp-witness`, `vmtest rosetta`).

/// The virtio-fs tag the host shares Rosetta under.
pub const TAG: &str = "rosetta";
/// Where the agent mounts the share, in its own mount namespace; no container sees it.
pub const MOUNT: &str = "/run/rosetta";
/// The translator inside the share.
pub const INTERPRETER: &str = "/run/rosetta/rosetta";
/// The name of the registration: the kernel shows it as a file of this name in `binfmt_misc`.
pub const NAME: &str = "rosetta";
/// Where `binfmt_misc` is mounted.
pub const BINFMT: &str = "/proc/sys/fs/binfmt_misc";

/// The first 20 bytes of an x86-64 ELF file: the magic, 64-bit, little-endian, version 1, any ABI, eight
/// bytes of padding, an executable (`ET_EXEC`, 2), machine `EM_X86_64` (62).
pub const X86_64_MAGIC: [u8; 20] = [
    0x7f, b'E', b'L', b'F', 2, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2, 0, 0x3e, 0,
];
/// Which bits of those bytes count. The ABI byte does not (Linux programs carry 0 or 3); the lowest bit of
/// the type does not, so a position-independent executable (`ET_DYN`, 3) matches as well; the lowest bits of
/// the data-encoding and version bytes do not, as in the mask Docker Desktop and QEMU's `binfmt` use.
pub const X86_64_MASK: [u8; 20] = [
    0xff, 0xff, 0xff, 0xff, 0xff, 0xfe, 0xfe, 0x00, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
    0xfe, 0xff, 0xff, 0xff,
];
/// `P`: the program keeps the `argv[0]` it was started with (without it the kernel puts the program's full
/// path there, and every x86-64 program's messages and `$0` differ from the arm64 build's: seen in the VM).
/// `C`: credentials come from the program and not from the translator, so a set-user-id x86-64 program works
/// as a native one does (and `O` with it: the program is handed over open, so an unreadable one runs).
/// `F`: the kernel opens the translator now and keeps it, so it is found from every mount namespace.
pub const FLAGS: &str = "PCF";

/// Every byte as `\xNN`: the kernel decodes these itself, so a zero byte or a colon in the magic cannot end
/// the field early.
fn escaped(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("\\x{byte:02x}")).collect()
}

/// What is written to `binfmt_misc`'s `register` file: `:name:M:offset:magic:mask:interpreter:flags`.
///
/// # Errors
/// A name or an interpreter path that the format cannot carry (a colon, a newline, an empty one), named.
pub fn registration(name: &str, interpreter: &str) -> Result<String, String> {
    let plain = |text: &str| !text.is_empty() && !text.contains([':', '\n', '\0', '\\']);
    if !plain(name) || name.contains('/') || name == "register" || name == "status" {
        return Err(format!(
            "{name:?} cannot be the name of a binfmt_misc entry"
        ));
    }
    if !plain(interpreter) || !interpreter.starts_with('/') || interpreter.len() > 127 {
        return Err(format!(
            "{interpreter:?} cannot be the interpreter of a binfmt_misc entry"
        ));
    }
    Ok(format!(
        ":{name}:M::{}:{}:{interpreter}:{FLAGS}",
        escaped(&X86_64_MAGIC),
        escaped(&X86_64_MASK)
    ))
}

/// Whether the text of a `binfmt_misc` entry (the file named after the registration) says the kernel will use
/// `interpreter`: the first line is `enabled` and the second names it.
#[must_use]
pub fn registered(entry: &str, interpreter: &str) -> bool {
    let mut lines = entry.lines();
    lines.next() == Some("enabled")
        && lines
            .next()
            .and_then(|line| line.strip_prefix("interpreter "))
            == Some(interpreter)
}

/// How the attempt to set translation up ended, for the agent's log and for `ready`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Translation {
    /// x86-64 programs run.
    On,
    /// The host shared no translator (Rosetta is not installed on the Mac, or this is not a Mac).
    NotShared,
    /// Something in the way, in words: the kernel lacks virtio-fs or `binfmt_misc`, or refused the registration.
    Failed(String),
}

impl Translation {
    /// One line for the log.
    #[must_use]
    pub fn describe(&self) -> String {
        match self {
            Self::On => format!("x86-64 programs run through Rosetta ({INTERPRETER})"),
            Self::NotShared => "the host shares no Rosetta, so only this machine's own architecture runs (on a Mac: Rosetta is not installed, `softwareupdate --install-rosetta`, or the engine left the share out)".to_owned(),
            Self::Failed(why) => format!("Rosetta is shared but cannot be used: {why}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The kernel's own reading of a registration (`fs/binfmt_misc.c`, `create_entry`): fields between the
    /// first character taken as the delimiter, then `\xNN` decoded in the magic and the mask.
    fn kernel_reads(line: &str) -> (String, Vec<u8>, Vec<u8>, String, String) {
        let delimiter = line.chars().next().unwrap();
        let fields: Vec<&str> = line[1..].split(delimiter).collect();
        assert_eq!(fields.len(), 7, "{fields:?}");
        assert_eq!(fields[1], "M");
        assert_eq!(fields[2], "", "offset 0");
        let decode = |text: &str| {
            let mut bytes = Vec::new();
            let mut rest = text.as_bytes();
            while let [first, tail @ ..] = rest {
                if *first == b'\\' {
                    assert_eq!(tail[0], b'x');
                    let hex = std::str::from_utf8(&tail[1..3]).unwrap();
                    bytes.push(u8::from_str_radix(hex, 16).unwrap());
                    rest = &tail[3..];
                } else {
                    bytes.push(*first);
                    rest = tail;
                }
            }
            bytes
        };
        (
            fields[0].to_owned(),
            decode(fields[3]),
            decode(fields[4]),
            fields[5].to_owned(),
            fields[6].to_owned(),
        )
    }

    fn matches(header: &[u8], magic: &[u8], mask: &[u8]) -> bool {
        magic
            .iter()
            .zip(mask)
            .zip(header)
            .all(|((magic, mask), byte)| byte & mask == magic & mask)
    }

    fn header(class: u8, abi: u8, kind: u8, machine: u16) -> Vec<u8> {
        let mut bytes = vec![0x7f, b'E', b'L', b'F', class, 1, 1, abi];
        bytes.extend([0; 8]);
        bytes.extend(u16::from(kind).to_le_bytes());
        bytes.extend(machine.to_le_bytes());
        bytes.extend([1, 0, 0, 0]);
        bytes
    }

    #[test]
    fn the_line_is_the_one_that_worked_by_hand_plus_argv0() {
        // spikes/e0-containers/vz/init-rosetta.sh, with the interpreter where the agent mounts it and `P`.
        assert_eq!(
            registration(NAME, INTERPRETER).unwrap(),
            r":rosetta:M::\x7f\x45\x4c\x46\x02\x01\x01\x00\x00\x00\x00\x00\x00\x00\x00\x00\x02\x00\x3e\x00:\xff\xff\xff\xff\xff\xfe\xfe\x00\xff\xff\xff\xff\xff\xff\xff\xff\xfe\xff\xff\xff:/run/rosetta/rosetta:PCF"
        );
    }

    #[test]
    fn the_kernel_would_read_it_as_x86_64_executables_only() {
        let line = registration(NAME, INTERPRETER).unwrap();
        // The kernel takes at most 1920 bytes, and the line must be text: no raw zero or newline in it.
        assert!(line.len() < 1920 && line.is_ascii() && !line.contains(['\0', '\n']));
        let (name, magic, mask, interpreter, flags) = kernel_reads(&line);
        assert_eq!(
            (name.as_str(), interpreter.as_str(), flags.as_str()),
            ("rosetta", INTERPRETER, "PCF")
        );
        assert_eq!((magic.len(), mask.len()), (20, 20));
        let fits = |header: &[u8]| matches(header, &magic, &mask);
        assert!(fits(&header(2, 0, 2, 62)), "a static x86-64 executable");
        assert!(
            fits(&header(2, 0, 3, 62)),
            "a position-independent x86-64 executable"
        );
        assert!(
            fits(&header(2, 3, 2, 62)),
            "one marked with the GNU/Linux ABI"
        );
        assert!(
            !fits(&header(2, 0, 2, 183)),
            "an arm64 executable: the agent itself"
        );
        assert!(
            !fits(&header(2, 0, 3, 183)),
            "a position-independent arm64 executable"
        );
        assert!(
            !fits(&header(1, 0, 2, 3)),
            "a 32-bit x86 executable: Rosetta does not run those"
        );
        assert!(!fits(&header(2, 0, 1, 62)), "an x86-64 object file");
        assert!(!fits(&header(2, 0, 4, 62)), "an x86-64 core file");
        assert!(!fits(b"#!/bin/sh\nexit 0\n\n\n\n"), "a script");
    }

    #[test]
    fn names_and_paths_the_format_cannot_carry_are_refused() {
        for name in ["", "a:b", "a/b", "register", "status", "a\nb"] {
            assert!(registration(name, INTERPRETER).is_err(), "{name:?}");
        }
        for path in [
            "",
            "rosetta",
            "/run/ro:setta",
            "/run/a\nb",
            &format!("/{}", "x".repeat(127)),
        ] {
            assert!(registration(NAME, path).is_err(), "{path:?}");
        }
    }

    #[test]
    fn the_entry_file_says_whether_it_is_in_force() {
        let entry = "enabled\ninterpreter /run/rosetta/rosetta\nflags: POCF\noffset 0\nmagic 7f454c4602010100000000000000000002003e00\nmask fffffffffffefe00fffffffffffffffffeffffff\n";
        assert!(registered(entry, INTERPRETER));
        assert!(!registered(
            &entry.replace("enabled", "disabled"),
            INTERPRETER
        ));
        assert!(!registered(entry, "/usr/bin/qemu-x86_64"));
        assert!(!registered("", INTERPRETER));
    }

    #[test]
    fn each_outcome_is_said_in_words() {
        assert!(Translation::On.describe().contains("/run/rosetta/rosetta"));
        assert!(Translation::NotShared.describe().contains("not installed"));
        assert!(
            Translation::Failed("mount: no such device".into())
                .describe()
                .ends_with("mount: no such device")
        );
    }
}
