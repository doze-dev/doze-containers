//! `vmtest stream-sessions`: processes' streams as sessions on the agent's dial port (`guest::STREAM_SESSIONS`,
//! `dial.sock` of the harness): the stream's hello opens the session, everything after it is frames each way,
//! each end its empty frame and not a half-close; sessions follow one another on one connection, a refused
//! ticket included.

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::time::Duration;

use doze_containers_proto::frames::{Deframer, push_frame};
use doze_containers_proto::guest::{Frame, Op, STREAM_SESSIONS};
use doze_containers_proto::{GUEST_PROTO, Hello, StreamTicket, wire};

use crate::scenarios::{Tally, signal, start};
use crate::{Image, Vm, command, shell};

/// One session: the hello, `input` as frames and the end frame; then the agent's frames to their end: its first
/// line (its hello or a refusal), and the rest.
fn session(
    conn: &mut UnixStream,
    ticket: &StreamTicket,
    input: &[&[u8]],
) -> Result<(String, Vec<u8>), String> {
    let hello = Hello {
        proto: GUEST_PROTO,
        peer: "engine".to_owned(),
        version: String::new(),
        stream: Some(ticket.clone()),
    };
    let mut out = wire::encode(&hello).map_err(|f| f.message)?;
    for piece in input {
        push_frame(&mut out, piece);
    }
    push_frame(&mut out, &[]);
    conn.write_all(&out).map_err(|e| e.to_string())?;
    let mut frames = Deframer::new();
    let mut got = Vec::new();
    let mut chunk = vec![0u8; 64 * 1024];
    while !frames.ended() {
        let n = conn.read(&mut chunk).map_err(|e| e.to_string())?;
        if n == 0 {
            return Err("the connection ended before the end frame".into());
        }
        let used = frames
            .feed(&chunk[..n], |p| -> Result<(), ()> {
                got.extend_from_slice(p);
                Ok(())
            })
            .map_err(|e| e.to_string())?
            .map_err(|()| "unreachable".to_owned())?;
        if used != n {
            return Err("bytes after the end frame".into());
        }
    }
    let at = got
        .iter()
        .position(|b| *b == b'\n')
        .ok_or("no first line")?;
    let rest = got.split_off(at + 1);
    Ok((String::from_utf8_lossy(&got).trim_end().to_owned(), rest))
}

/// The payload of Docker's 8-byte frames, every stream together.
fn unframed(mut bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    while bytes.len() >= 8 {
        let size = u32::from_be_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]) as usize;
        let end = (8 + size).min(bytes.len());
        out.extend_from_slice(&bytes[8..end]);
        bytes = &bytes[end..];
    }
    out
}

fn exec(vm: &mut Vm, image: &Image, request: &doze_runspec::ContainerRequest) -> StreamTicket {
    let stdio = vm.ticket();
    let plan = vm.spec("box", image, request);
    vm.call(Op::Exec {
        container: "box".into(),
        plan: Some(Box::new(plan)),
        stdio: stdio.clone(),
    })
    .unwrap_or_else(|f| panic!("exec: {}", f.message));
    stdio
}

/// One file as a ustar archive: its 512-byte header, the data padded to 512, and the end (two empty blocks).
fn tar_of(name: &str, data: &[u8]) -> Vec<u8> {
    let mut head = [0u8; 512];
    head[..name.len()].copy_from_slice(name.as_bytes());
    head[100..108].copy_from_slice(b"0000644\0");
    head[108..116].copy_from_slice(b"0000000\0");
    head[116..124].copy_from_slice(b"0000000\0");
    head[124..136].copy_from_slice(format!("{:011o}\0", data.len()).as_bytes());
    head[136..148].copy_from_slice(b"00000000000\0");
    head[156] = b'0';
    head[257..263].copy_from_slice(b"ustar\0");
    head[263..265].copy_from_slice(b"00");
    head[148..156].copy_from_slice(b"        ");
    let sum: u32 = head.iter().map(|b| u32::from(*b)).sum();
    head[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
    let mut tar = head.to_vec();
    tar.extend_from_slice(data);
    tar.resize(tar.len().div_ceil(512) * 512 + 1024, 0);
    tar
}

/// Archives through sessions (served straight on the frames by the agent, no socket pair): a 3 MB file in,
/// read back out, a refused archive whose input is still read to its end, and the connection whole after each.
fn archives(vm: &mut Vm, conn: &mut UnixStream, t: &mut Tally) {
    let data: Vec<u8> = (0..3_000_000u32).map(|i| (i % 253) as u8).collect();
    let tar = tar_of("big.bin", &data);
    let put = vm.ticket();
    vm.call(Op::ArchivePut {
        container: "box".into(),
        path: "/tmp".into(),
        stdio: put.clone(),
        no_overwrite_dir_non_dir: false,
        chown: None,
    })
    .unwrap_or_else(|f| panic!("archive-put: {}", f.message));
    let pieces: Vec<&[u8]> = tar.chunks(100_000).collect();
    let got = session(conn, &put, &pieces);
    t.check(
        "an archive in, as a session: the agent's hello, then its `ok` line, and the session ends whole",
        got.as_ref().is_ok_and(|(first, rest)| {
            wire::decode::<Hello>(first.as_bytes()).is_ok()
                && matches!(wire::decode::<Frame>(rest.strip_suffix(b"\n").unwrap_or(rest)), Ok(Frame::Ok { .. }))
        }),
        got.as_ref().map(|(f, r)| (f.clone(), String::from_utf8_lossy(r).into_owned())),
    );
    let get = vm.ticket();
    let found = vm.call(Op::ArchiveGet {
        container: "box".into(),
        path: "/tmp/big.bin".into(),
        stdio: get.clone(),
    });
    let got = session(conn, &get, &[]);
    t.check(
        "on the same connection, the file out again whole in its archive",
        found.is_ok()
            && got.as_ref().is_ok_and(|(_, rest)| {
                rest.len() >= 512 + data.len() && rest[512..512 + data.len()] == data[..]
            }),
        got.as_ref().map(|(f, r)| (f.clone(), r.len())),
    );
    let bad = vm.ticket();
    vm.call(Op::ArchivePut {
        container: "box".into(),
        path: "/tmp".into(),
        stdio: bad.clone(),
        no_overwrite_dir_non_dir: false,
        chown: None,
    })
    .unwrap_or_else(|f| panic!("archive-put: {}", f.message));
    let junk = vec![7u8; 2_000_000];
    let got = session(conn, &bad, &[&junk]);
    t.check(
        "a refused archive: its `err` line after all of its input, and the session still whole",
        got.as_ref().is_ok_and(|(_, rest)| {
            matches!(wire::decode::<Frame>(rest.strip_suffix(b"\n").unwrap_or(rest)), Ok(Frame::Err { .. }))
        }),
        got.as_ref().map(|(f, r)| (f.clone(), String::from_utf8_lossy(r).into_owned())),
    );
}

/// `vmtest stream-sessions`.
pub(crate) fn run(images: &[Image]) {
    let [alpine, ..] = images else { panic!() };
    let mut vm = Vm::boot(&[alpine], 1024);
    let mut t = Tally::new();
    t.check(
        "the agent says its dial port carries stream sessions",
        vm.capabilities
            .features
            .iter()
            .any(|f| f == STREAM_SESSIONS),
        &vm.capabilities.features,
    );
    let main = start(&mut vm, "box", alpine, &shell("sleep 300"));
    let mut conn = UnixStream::connect(vm.sockets.join("dial.sock"))
        .unwrap_or_else(|e| panic!("dial.sock (a harness built from this tree's boot.swift): {e}"));
    conn.set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let opened =
        |first: &str| wire::decode::<Hello>(first.as_bytes()).is_ok_and(|h| h.peer == "agent");

    let echo = exec(&mut vm, alpine, &command(&["echo", "through a session"]));
    let got = session(&mut conn, &echo, &[]);
    t.check(
        "an exec's output arrives in frames after the agent's hello, and ends with the end frame",
        got.as_ref()
            .is_ok_and(|(first, rest)| opened(first) && unframed(rest) == b"through a session\n"),
        &got,
    );

    let cat = exec(
        &mut vm,
        alpine,
        &doze_runspec::ContainerRequest {
            open_stdin: true,
            ..command(&["cat"])
        },
    );
    let got = session(&mut conn, &cat, &[b"one ", b"two\n"]);
    t.check(
        "on the same connection: input in frames reaches the process, and the end frame ends its input",
        got.as_ref()
            .is_ok_and(|(first, rest)| opened(first) && unframed(rest) == b"one two\n"),
        &got,
    );

    archives(&mut vm, &mut conn, &mut t);

    let refused = session(&mut conn, &StreamTicket("t-none".into()), &[]);
    t.check(
        "a ticket no process has is refused in the frames, and the session still ends whole",
        refused.as_ref().is_ok_and(|(first, rest)| {
            rest.is_empty()
                && matches!(wire::decode::<Frame>(first.as_bytes()), Ok(Frame::Err { fault, .. }) if fault.message.contains("no process has that stream"))
        }),
        &refused,
    );

    let big = exec(
        &mut vm,
        alpine,
        &shell("head -c 3000000 /dev/zero | tr '\\0' x; echo; echo to-err >&2"),
    );
    let got = session(&mut conn, &big, &[]);
    t.check(
        "after the refusal the connection carries the next: 3 MB whole, stderr too",
        got.as_ref().is_ok_and(|(first, rest)| {
            let all = unframed(rest);
            opened(first) && all.len() == 3_000_000 + 1 + 7 && all.ends_with(b"to-err\n")
        }),
        got.as_ref().map(|(f, r)| (f.clone(), r.len())),
    );

    // Many sessions at once, each its own connection, a few in turn on each: execs that read their input.
    let path = vm.sockets.join("dial.sock");
    let tickets: Vec<StreamTicket> = (0..64)
        .map(|_| {
            exec(
                &mut vm,
                alpine,
                &doze_runspec::ContainerRequest {
                    open_stdin: true,
                    ..command(&["cat"])
                },
            )
        })
        .collect();
    let workers: Vec<_> = tickets
        .chunks(8)
        .map(|some| {
            let (path, some) = (path.clone(), some.to_vec());
            std::thread::spawn(move || {
                let mut conn = UnixStream::connect(&path).unwrap();
                conn.set_read_timeout(Some(Duration::from_secs(10)))
                    .unwrap();
                some.iter()
                    .filter(|ticket| {
                        let words = format!("for {}\n", ticket.0);
                        session(&mut conn, ticket, &[words.as_bytes()])
                            .is_ok_and(|(_, rest)| unframed(&rest) == words.as_bytes())
                    })
                    .count()
            })
        })
        .collect();
    let ok: usize = workers.into_iter().map(|w| w.join().unwrap_or(0)).sum();
    t.check(
        "64 sessions on 8 connections at once, all whole",
        ok == 64,
        ok,
    );
    signal(&mut vm, "box", 9, true);
    let _ = vm.client.wait_exit(&main);
    vm.release("box");
    vm.shutdown();
    t.finish();
}
