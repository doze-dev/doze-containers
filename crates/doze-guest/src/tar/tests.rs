#![allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::panic)]

use proptest::prelude::*;

use super::*;

/// Writes entries with their content as one archive.
pub(super) fn archive(entries: &[(Entry, Vec<u8>)]) -> Vec<u8> {
    let mut out = Vec::new();
    for (entry, content) in entries {
        out.extend_from_slice(&header(entry).unwrap());
        if entry.kind == Kind::File {
            out.extend_from_slice(content);
            out.resize(out.len() + padding(entry.size), 0);
        }
    }
    out.extend_from_slice(&END);
    out
}

/// Entries, each with its content.
pub(super) type Files = Vec<(Entry, Vec<u8>)>;

/// Reads an archive given in pieces of `step` bytes: every entry with its content, and whether the end
/// marker was seen.
pub(super) fn read(bytes: &[u8], step: usize) -> Result<(Files, bool), TarError> {
    let mut reader = Reader::new();
    let mut entries: Vec<(Entry, Vec<u8>)> = Vec::new();
    let mut open = false;
    let mut ended = false;
    for piece in bytes.chunks(step.max(1)) {
        let mut input = piece;
        while let Some(event) = reader.next(&mut input)? {
            match event {
                Event::Entry(entry) => {
                    assert!(!open, "an entry began before the last one ended");
                    open = true;
                    entries.push((*entry, Vec::new()));
                }
                Event::Data(data) => entries.last_mut().unwrap().1.extend_from_slice(data),
                Event::EndOfEntry => {
                    assert!(open);
                    open = false;
                }
                Event::End => ended = true,
            }
        }
    }
    reader.finish()?;
    assert!(!open);
    Ok((entries, ended))
}

fn file(path: &str, content: &[u8]) -> (Entry, Vec<u8>) {
    let entry = Entry {
        path: path.into(),
        mode: 0o644,
        size: content.len() as u64,
        mtime: 1_000_000_000,
        ..Entry::default()
    };
    (entry, content.to_vec())
}

#[test]
fn a_plain_entry_is_one_ustar_block_that_any_tar_reads() {
    let (entry, _) = file("etc/hosts", b"127.0.0.1 localhost\n");
    let block = header(&entry).unwrap();
    assert_eq!(block.len(), 512);
    assert_eq!(&block[..9], b"etc/hosts");
    assert_eq!(&block[100..108], b"0000644\0");
    assert_eq!(&block[124..136], b"00000000024\0");
    assert_eq!(&block[136..148], b"07346545000\0");
    assert_eq!(block[156], b'0');
    assert_eq!(&block[257..265], b"ustar\x0000");
    // The checksum is six octal digits, a NUL and a space, and is the sum with itself read as spaces.
    let sum: u32 = block
        .iter()
        .enumerate()
        .map(|(i, b)| {
            if (148..156).contains(&i) {
                32
            } else {
                u32::from(*b)
            }
        })
        .sum();
    assert_eq!(&block[148..156], format!("{sum:06o}\0 ").as_bytes());
    assert_eq!(
        (padding(0), padding(1), padding(512), padding(513)),
        (0, 511, 0, 511)
    );
}

/// One entry of every kind, with every field set to something.
fn one_of_each() -> Files {
    let entry = |path: &str, kind: Kind, mode: u32, link: &str, device: (u32, u32)| {
        let entry = Entry {
            path: path.into(),
            kind,
            mode,
            uid: 7,
            gid: 8,
            mtime: 981_173_106,
            link: link.into(),
            device,
            ..Entry::default()
        };
        (entry, Vec::new())
    };
    let mut suid = file("dir/suid", b"abc");
    (suid.0.mode, suid.0.uid, suid.0.gid) = (0o4755, 1234, 5678);
    vec![
        entry("dir", Kind::Dir, 0o2750, "", (0, 0)),
        file("dir/file", &[7u8; 1300]),
        suid,
        entry("dir/link", Kind::Symlink, 0o777, "../elsewhere", (0, 0)),
        entry("dir/hard", Kind::Hardlink, 0o644, "dir/file", (0, 0)),
        entry("dir/null", Kind::Char, 0o666, "", (1, 3)),
        entry("dir/disk", Kind::Block, 0o660, "", (259, 1_048_575)),
        entry("dir/pipe", Kind::Fifo, 0o600, "", (0, 0)),
        file("empty", b""),
    ]
}

#[test]
fn every_kind_and_every_field_comes_back() {
    let entries = one_of_each();
    let bytes = archive(&entries);
    assert_eq!(bytes.len() % 512, 0);
    for step in [1, 7, 511, 512, 513, 4096, bytes.len()] {
        let (got, ended) = read(&bytes, step).unwrap();
        assert!(ended);
        assert_eq!(got, entries, "in pieces of {step}");
    }
}

#[test]
fn what_ustar_cannot_say_goes_in_a_pax_header() {
    let long = format!("{}/{}", "d".repeat(150), "f".repeat(100));
    let longer = format!("{}/{}", "d".repeat(200), "f".repeat(120));
    let entries = vec![
        // Fits the prefix and name fields: no extended header.
        file(&long, b"x"),
        // Does not: an extended header carries the path.
        file(&longer, b"y"),
        (
            Entry {
                path: "big".into(),
                size: 0,
                uid: 4_000_000_000,
                gid: 2_097_152,
                mtime: -5,
                mtime_nanos: 250_000_000,
                xattrs: vec![
                    (
                        "security.capability".into(),
                        vec![1, 0, 0, 2, 0, 0x20, 0, 0],
                    ),
                    ("user.note".into(), b"two\nlines = fine".to_vec()),
                ],
                ..Entry::default()
            },
            vec![],
        ),
        (
            Entry {
                path: "far".into(),
                kind: Kind::Symlink,
                link: "t".repeat(300).into(),
                mtime: 1,
                mtime_nanos: 999_999_999,
                ..Entry::default()
            },
            vec![],
        ),
        (
            Entry {
                path: "\u{e9}t\u{e9}/caf\u{e9}".into(),
                kind: Kind::Dir,
                ..Entry::default()
            },
            vec![],
        ),
    ];
    assert_eq!(header(&entries[0].0).unwrap().len(), 512);
    assert!(header(&entries[1].0).unwrap().len() > 512);
    let bytes = archive(&entries);
    assert_eq!(read(&bytes, 100).unwrap().0, entries);
    // A size of 8 GiB or more is in the extended header too (the content is not written here).
    let huge = Entry {
        path: "huge".into(),
        size: 9 << 30,
        ..Entry::default()
    };
    let block = header(&huge).unwrap();
    let mut reader = Reader::new();
    let mut input = block.as_slice();
    let Some(Event::Entry(got)) = reader.next(&mut input).unwrap() else {
        panic!("an entry")
    };
    assert_eq!(*got, huge);
}

#[test]
fn what_cannot_be_written_is_refused() {
    let entry = |change: &dyn Fn(&mut Entry)| {
        let mut entry = file("a", b"").0;
        change(&mut entry);
        header(&entry)
    };
    assert!(entry(&|e| e.path = Vec::new()).is_err());
    assert!(entry(&|e| e.path = b"a\0b".to_vec()).is_err());
    assert!(entry(&|e| e.link = b"a\0b".to_vec()).is_err());
    assert!(entry(&|e| e.mtime_nanos = 1_000_000_000).is_err());
    assert!(entry(&|e| e.xattrs = vec![(b"a=b".to_vec(), vec![])]).is_err());
    assert!(entry(&|e| e.xattrs = vec![(Vec::new(), vec![])]).is_err());
    assert!(entry(&|_| {}).is_ok());
}

#[test]
fn a_broken_archive_is_refused_by_what_is_wrong_with_it() {
    let bytes = archive(&[file("a", b"hello"), file("b", b"world")]);
    // Cut anywhere but between entries or after the end: the archive ends in the middle of an entry.
    for cut in [1, 511, 513, 1023, 1025, 1500] {
        let fault = read(&bytes[..cut], 64).unwrap_err();
        assert!(fault.0.contains("ends in the middle"), "{cut}: {fault}");
    }
    // Cut between entries, or with only one of the two zero blocks: readable, and the marker was not seen.
    assert_eq!(read(&bytes[..1024], 64).unwrap().0.len(), 1);
    assert_eq!(
        read(&bytes[..2048], 64).unwrap(),
        (vec![file("a", b"hello"), file("b", b"world")], false)
    );
    assert!(!read(&bytes[..2048 + 512], 64).unwrap().1);
    // A changed byte in a header is a wrong checksum.
    let mut changed = bytes.clone();
    changed[0] = b'z';
    assert!(read(&changed, 64).unwrap_err().0.contains("checksum"));
    // Not a tar at all.
    assert!(read(&[b'x'; 2048], 512).is_err());
    // Entry types this does not read are named.
    let mut sparse = header(&file("s", b"").0).unwrap();
    sparse[156] = b'S';
    let sum = checksum(&sparse);
    sparse[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
    assert!(read(&sparse, 512).unwrap_err().0.contains("sparse"));
    sparse[156] = b'V';
    let sum = checksum(&sparse);
    sparse[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
    assert!(
        read(&sparse, 512)
            .unwrap_err()
            .0
            .contains("unhandled tar header type 'V'")
    );
    // Bytes after the end marker are not looked at.
    let mut trailing = bytes.clone();
    trailing.extend_from_slice(b"anything at all");
    assert!(read(&trailing, 100).unwrap().1);
    // An extended header cannot make the reader hold more than a megabyte.
    let mut pax = header(&file("p", b"").0).unwrap();
    pax[156] = b'x';
    pax[124..136].copy_from_slice(b"00010000001\0");
    let sum = checksum(&pax);
    pax[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
    assert!(
        read(&pax, 512)
            .unwrap_err()
            .0
            .contains("extended header of")
    );
}

#[test]
fn old_and_gnu_headers_are_read() {
    // A v7 header: no magic, a directory is a name that ends in a slash, the prefix field is not a prefix.
    let mut v7 = header(&file("olddir/", b"").0).unwrap();
    v7[156] = 0;
    v7[257..265].fill(0);
    v7[345..350].copy_from_slice(b"junk!");
    let sum = checksum(&v7);
    v7[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
    let (got, _) = read(&v7, 512).unwrap();
    assert_eq!(
        (got[0].0.kind, got[0].0.path.as_slice()),
        (Kind::Dir, b"olddir".as_slice())
    );
    // GNU: a long name in an `L` entry before the real one, and a number in base 256.
    let name = "n".repeat(300);
    let mut long = header(&file("././@LongLink", name.as_bytes()).0).unwrap();
    long[156] = b'L';
    let sum = checksum(&long);
    long[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
    let mut gnu = long;
    gnu.extend_from_slice(name.as_bytes());
    gnu.resize(gnu.len() + padding(300), 0);
    let mut real = header(&file("truncated", b"").0).unwrap();
    real[108..116].copy_from_slice(&[0x80, 0, 0, 0, 0xee, 0x6b, 0x28, 0x00]);
    let sum = checksum(&real);
    real[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
    gnu.extend_from_slice(&real);
    let (got, _) = read(&gnu, 97).unwrap();
    assert_eq!(got[0].0.path, name.as_bytes());
    assert_eq!(got[0].0.uid, 4_000_000_000);
    // A global extended header is passed over, whatever it says.
    let mut global = header(&file("g", b"30 comment=nothing to see here\n").0).unwrap();
    global[156] = b'g';
    let sum = checksum(&global);
    global[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
    global.extend_from_slice(b"30 comment=nothing to see here\n");
    global.resize(1024, 0);
    global.extend_from_slice(&archive(&[file("after", b"z")]));
    assert_eq!(read(&global, 33).unwrap().0, vec![file("after", b"z")]);
}

fn any_entry() -> impl Strategy<Value = (Entry, Vec<u8>)> {
    let bytes = |most: usize| {
        prop::collection::vec(any::<u8>().prop_filter("no NUL", |b| *b != 0), 1..most)
    };
    let path = bytes(400).prop_map(|mut path| {
        // The reader gives a path without its last slashes, as the writer is given one.
        while path.len() > 1 && path.ends_with(b"/") {
            path.pop();
        }
        if path == b"/" { b"x".to_vec() } else { path }
    });
    let kind = prop_oneof![
        Just(Kind::File),
        Just(Kind::Dir),
        Just(Kind::Symlink),
        Just(Kind::Hardlink),
        Just(Kind::Char),
        Just(Kind::Block),
        Just(Kind::Fifo),
    ];
    let numbers = (
        0u32..0o10000,
        any::<u32>(),
        any::<u32>(),
        -1_000_000_000_000i64..1_000_000_000_000,
        0u32..1_000_000_000,
    );
    let xattr = (
        "[a-z.]{1,20}".prop_map(String::into_bytes),
        prop::collection::vec(any::<u8>(), 0..40),
    );
    (
        path,
        kind,
        numbers,
        bytes(250),
        (0u32..4096, 0u32..1_048_576),
        prop::collection::vec(xattr, 0..3),
        prop::collection::vec(any::<u8>(), 0..1500),
    )
        .prop_map(
            |(path, kind, (mode, uid, gid, mtime, nanos), link, device, xattrs, content)| {
                let is_link = matches!(kind, Kind::Symlink | Kind::Hardlink);
                let is_file = kind == Kind::File;
                let entry = Entry {
                    path,
                    kind,
                    mode,
                    uid: u64::from(uid),
                    gid: u64::from(gid),
                    size: if is_file { content.len() as u64 } else { 0 },
                    mtime,
                    mtime_nanos: nanos,
                    link: if is_link { link } else { Vec::new() },
                    device: if matches!(kind, Kind::Char | Kind::Block) {
                        device
                    } else {
                        (0, 0)
                    },
                    xattrs,
                };
                (entry, if is_file { content } else { Vec::new() })
            },
        )
}

proptest! {
    /// Whatever is written is read back the same, however the bytes are cut up on the way.
    #[test]
    fn what_is_written_is_read_back(entries in prop::collection::vec(any_entry(), 0..8), step in 1usize..3000) {
        let bytes = archive(&entries);
        prop_assert_eq!(bytes.len() % 512, 0);
        let (got, ended) = read(&bytes, step).unwrap();
        prop_assert!(ended);
        prop_assert_eq!(got, entries);
    }

    /// No input makes the reader panic, loop, or hold more than its bound.
    #[test]
    fn any_bytes_are_read_or_refused(bytes in prop::collection::vec(any::<u8>(), 0..3000), step in 1usize..700) {
        let _ = read(&bytes, step);
    }

    /// Nor does an archive with some of its bytes changed.
    #[test]
    fn a_damaged_archive_is_read_or_refused(
        entries in prop::collection::vec(any_entry(), 1..5),
        damage in prop::collection::vec((any::<prop::sample::Index>(), any::<u8>()), 1..6),
    ) {
        let mut bytes = archive(&entries);
        for (at, byte) in damage {
            let at = at.index(bytes.len());
            bytes[at] = byte;
        }
        let mut reader = Reader::new();
        let mut input = bytes.as_slice();
        let mut content = 0usize;
        while let Ok(Some(event)) = reader.next(&mut input) {
            if let Event::Data(data) = event {
                content += data.len();
            }
        }
        prop_assert!(content <= bytes.len());
    }
}
