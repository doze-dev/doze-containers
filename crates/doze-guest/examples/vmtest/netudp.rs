//! Networking in the VM: UDP by `dial`. Datagrams to and from a container's port over a stream connection,
//! against an echo server and a DNS server (both node's `dgram`), and how such a stream ends.

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

use doze_containers_proto::ErrorCode;
use doze_containers_proto::guest::Op;
use doze_guest::datagram::{Framed, MAX};
use doze_runspec::net::encode_query;
use doze_runspec::{ContainerRequest, NetworkMode};

use crate::net::Net;
use crate::scenarios::Tally;
use crate::{Image, Vm};

/// Sends back every datagram to where it came from, the empty one too.
const ECHO: &str = "const s = require('dgram').createSocket({ type: 'udp4', recvBufferSize: 4 << 20, sendBufferSize: 4 << 20 }); s.on('message', (m, r) => s.send(m, r.port, r.address)); s.bind(7, () => console.log('ready'));";

/// A DNS server of one name: `udp.doze.test` is 10.9.8.7, anything else does not exist.
/// It binds the container's own address, not every address: on a user-defined network the agent's DNS server
/// has 127.0.0.11:53 in the container's namespace, and a bind of 0.0.0.0:53 there fails with EADDRINUSE.
pub(crate) const DNS: &str = "const s = require('dgram').createSocket('udp4'); s.on('message', (q, r) => { let i = 12; const labels = []; while (q[i]) { labels.push(q.subarray(i + 1, i + 1 + q[i]).toString()); i += q[i] + 1; } i += 5; const known = labels.join('.') === 'udp.doze.test' && q.readUInt16BE(i - 4) === 1; const head = Buffer.from(q.subarray(0, i)); head[2] = 0x84 | (q[2] & 1); head[3] = known ? 0 : 3; head.writeUInt16BE(known ? 1 : 0, 6); head.writeUInt16BE(0, 8); head.writeUInt16BE(0, 10); const answer = known ? Buffer.from([0xc0, 0x0c, 0, 1, 0, 1, 0, 0, 0x0e, 0x10, 0, 4, 10, 9, 8, 7]) : Buffer.alloc(0); s.send(Buffer.concat([head, answer]), r.port, r.address); }); s.on('error', (e) => { console.log('failed ' + e.code); process.exit(1); }); s.bind(53, require('os').networkInterfaces().eth0[0].address, () => console.log('ready'));";

type Udp = Framed<UnixStream>;

fn node(
    net: &mut Net,
    vm: &mut Vm,
    name: &str,
    image: &Image,
    script: &str,
) -> doze_containers_proto::StreamTicket {
    let request = ContainerRequest {
        network_mode: NetworkMode::Named("udp".to_owned()),
        entrypoint: Some(vec!["node".into(), "-e".into(), script.into()]),
        command: Some(vec![]),
        ..ContainerRequest::default()
    };
    let stdio = net.start(vm, name, image, &request);
    vm.client
        .wait_output(&stdio, |o| o.stdout.ends_with(b"\n"))
        .unwrap_or_else(|f| panic!("{name}: {} {}", f.message, vm.client.stderr(&stdio)));
    assert_eq!(vm.client.stdout(&stdio), "ready\n", "{name}");
    stdio
}

fn dial(vm: &mut Vm, container: &str, port: u16) -> Udp {
    let ticket = vm.ticket();
    let udp = vm
        .client
        .dial_udp(container, port, &ticket)
        .unwrap_or_else(|f| panic!("dial {container}:{port}/udp: {}", f.message));
    udp.stream()
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    udp
}

/// Bytes that differ from place to place and from one datagram to the next.
fn pattern(length: usize, seed: u32) -> Vec<u8> {
    let mut state = seed.wrapping_mul(2_654_435_761).wrapping_add(1);
    (0..length)
        .map(|_| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (state >> 24) as u8
        })
        .collect()
}

/// How many UDP sockets the guest's own network namespace has (the agent's dialled sockets are there).
fn sockets(vm: &mut Vm, net: &mut Net, alpine: &Image, name: &str) -> Option<u32> {
    let (_, out, _) = net.run(
        vm,
        name,
        alpine,
        &NetworkMode::Host,
        "grep ^UDP: /proc/net/sockstat",
    );
    out.split_whitespace().nth(2)?.parse().ok()
}

fn echo(vm: &mut Vm, t: &mut Tally) {
    let mut udp = dial(vm, "echo", 7);
    let mut wrong = Vec::new();
    for (n, length) in [1usize, 512, 1472, 9000, MAX].into_iter().enumerate() {
        let sent = pattern(length, n as u32);
        udp.send(&sent).unwrap();
        match udp.recv() {
            Ok(Some(back)) if back == sent => {}
            other => wrong.push((
                length,
                other.map(|o| o.map(|d| d.len())).map_err(|e| e.to_string()),
            )),
        }
    }
    t.check(
        "datagrams of 1, 512, 1472, 9000 and 65507 bytes come back from a UDP echo server byte for byte",
        wrong.is_empty(),
        &wrong,
    );
    // Several before any answer is read: each comes back as itself, not run together.
    let sizes = [1usize, 512, 0, 1472, 3, 9000];
    for (n, length) in sizes.iter().enumerate() {
        udp.send(&pattern(*length, 100 + n as u32)).unwrap();
    }
    let back: Vec<Vec<u8>> = sizes
        .iter()
        .map_while(|_| udp.recv().ok().flatten())
        .collect();
    let same = back.len() == sizes.len()
        && back
            .iter()
            .zip(&sizes)
            .enumerate()
            .all(|(n, (got, length))| *got == pattern(*length, 100 + n as u32));
    t.check(
        "six datagrams sent back to back (one of them empty) come back as six, each with its own boundaries",
        same,
        back.iter().map(Vec::len).collect::<Vec<_>>(),
    );
    let refused = udp.send(&vec![0; MAX + 1]);
    udp.send(b"still good").unwrap();
    t.check(
        "a datagram of 65508 bytes is refused before it is written, and the stream goes on",
        refused.is_err() && udp.recv().ok().flatten().as_deref() == Some(b"still good".as_slice()),
        &refused,
    );
    thousand(&mut udp, t);
}

/// 1,000 datagrams on one stream, each numbered. First fifty at a time (send fifty, read fifty), where none
/// may be lost; then all at once, which is faster than node empties its socket: there the kernel drops what
/// its buffer cannot hold, as UDP does, and the count is printed, not judged.
fn thousand(udp: &mut Udp, t: &mut Tally) {
    let numbered = |n: u32| {
        let mut datagram = n.to_be_bytes().to_vec();
        datagram.extend_from_slice(&pattern(28, n));
        datagram
    };
    let (began, count) = (Instant::now(), 1000u32);
    let (mut got, mut in_order) = (0u32, true);
    for n in 0..count {
        udp.send(&numbered(n)).unwrap();
        while (n + 1) % 50 == 0 && got <= n {
            let Ok(Some(datagram)) = udp.recv() else {
                break;
            };
            in_order &= datagram == numbered(got);
            got += 1;
        }
    }
    println!(
        "    1000 datagrams of 32 bytes, fifty at a time, sent and answered in {:?}",
        began.elapsed()
    );
    t.check(
        "1,000 datagrams in a row: 1,000 answers, in order, each its own",
        got == count && in_order,
        (got, in_order),
    );
    let began = Instant::now();
    for n in 0..count {
        udp.send(&numbered(n)).unwrap();
    }
    let sent_in = began.elapsed();
    udp.stream()
        .set_read_timeout(Some(Duration::from_millis(500)))
        .unwrap();
    let (mut back, mut whole) = (0u32, true);
    while let Ok(Some(datagram)) = udp.recv() {
        let n = datagram.first_chunk::<4>().map(|b| u32::from_be_bytes(*b));
        whole &= n.is_some_and(|n| datagram == numbered(n));
        back += 1;
        if back == count {
            break;
        }
    }
    println!(
        "    1000 more all at once (written in {sent_in:?}): {back} answered, the rest dropped by a full socket buffer"
    );
    t.check(
        "a burst loses datagrams whole or not at all: every answer is one of those sent, intact",
        whole && back > 0,
        (back, whole),
    );
}

fn dns(vm: &mut Vm, t: &mut Tally) {
    let mut udp = dial(vm, "dns", 53);
    let query = encode_query(0x1d0e, "udp.doze.test", 1);
    udp.send(&query).unwrap();
    let answer = udp.recv().ok().flatten().unwrap_or_default();
    let word = |at: usize| {
        answer
            .get(at..at + 2)
            .map(|b| u16::from_be_bytes([b[0], b[1]]))
    };
    let question = query.len();
    let record = answer.get(question..).unwrap_or_default();
    let decoded = (
        word(0),                                         // the id
        word(2).map(|flags| (flags >> 15, flags & 0xf)), // a response, and its code
        word(4),
        word(6),
        answer.get(12..question) == query.get(12..), // the question, repeated
        record.get(..12) == Some(&[0xc0, 0x0c, 0, 1, 0, 1, 0, 0, 0x0e, 0x10, 0, 4]),
        record.get(12..),
    );
    t.check(
        "a DNS question over a dialled UDP stream is answered: udp.doze.test A 10.9.8.7",
        decoded
            == (
                Some(0x1d0e),
                Some((1, 0)),
                Some(1),
                Some(1),
                true,
                true,
                Some(&[10u8, 9, 8, 7][..]),
            ),
        (&decoded, answer.len()),
    );
    udp.send(&encode_query(0x1d0f, "nobody.doze.test", 1))
        .unwrap();
    let answer = udp.recv().ok().flatten().unwrap_or_default();
    t.check(
        "and a name the server does not have is NXDOMAIN, on the same stream",
        answer.get(..4) == Some(&[0x1d, 0x0f, 0x85, 0x03]) && answer.get(6..8) == Some(&[0, 0]),
        &answer,
    );
}

fn endings(vm: &mut Vm, net: &mut Net, alpine: &Image, t: &mut Tally) {
    // A length no datagram can have: the agent ends the stream.
    let mut udp = dial(vm, "echo", 7);
    udp.send(b"ok").unwrap();
    let before = udp.recv().ok().flatten();
    udp.stream().write_all(&[0xff, 0xe4, 1, 2, 3]).unwrap();
    let mut rest = Vec::new();
    let ended = udp.stream().read_to_end(&mut rest);
    t.check(
        "a length above 65507 (here 65508) ends the stream, with nothing more on it",
        before.as_deref() == Some(b"ok".as_slice()) && ended.is_ok() && rest.is_empty(),
        (&before, &ended, &rest),
    );
    // A port nobody listens on: the dial is answered (nothing is sent to find out), and datagrams vanish.
    let mut nobody = dial(vm, "echo", 9);
    nobody
        .stream()
        .set_read_timeout(Some(Duration::from_millis(300)))
        .unwrap();
    nobody.send(b"anyone?").unwrap();
    let first = nobody.recv().map_err(|e| e.kind());
    nobody.send(b"anyone?").unwrap();
    let second = nobody.recv().map_err(|e| e.kind());
    let quiet = |r: &Result<Option<Vec<u8>>, std::io::ErrorKind>| {
        matches!(
            r,
            Err(std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut)
        )
    };
    t.check(
        "a port nobody listens on: datagrams are lost and the stream stays open",
        quiet(&first) && quiet(&second),
        (&first, &second),
    );
    drop(nobody);
    let ticket = vm.ticket();
    let unknown = vm.call(Op::Dial {
        container: "echo".into(),
        port: 7,
        address: None,
        stdio: ticket,
        protocol: Some("sctp".into()),
        wait_ms: 0,
    });
    t.check(
        "a protocol the agent does not know is refused as invalid",
        unknown
            .as_ref()
            .is_err_and(|f| f.code == ErrorCode::Invalid),
        &unknown,
    );
    // Sockets: each dial is one UDP socket in the guest, and none is left when its stream is closed.
    std::thread::sleep(Duration::from_millis(300));
    let before = sockets(vm, net, alpine, "count0");
    let mut open: Vec<Udp> = (0..5).map(|_| dial(vm, "echo", 7)).collect();
    let unclaimed = vm.ticket();
    let waiting = vm.call(Op::Dial {
        container: "echo".into(),
        port: 7,
        address: None,
        stdio: unclaimed,
        protocol: Some("udp".into()),
        wait_ms: 0,
    });
    let during = sockets(vm, net, alpine, "count1");
    let engine_closed: Vec<Udp> = open.drain(..2).collect();
    drop(engine_closed);
    std::thread::sleep(Duration::from_millis(300));
    let after_two = sockets(vm, net, alpine, "count2");
    t.check(
        "each UDP dial is one socket in the guest, and closing a stream closes its socket",
        waiting.is_ok() && during == before.map(|b| b + 6) && after_two == before.map(|b| b + 4),
        (before, during, after_two),
    );
    // The engine goes away: the control connection closes, and every dial with it, claimed or not.
    vm.reconnect();
    let ended: Vec<_> = open
        .iter_mut()
        .map(|udp| udp.recv().map_err(|e| e.kind()))
        .collect();
    std::thread::sleep(Duration::from_millis(300));
    let after_all = sockets(vm, net, alpine, "count3");
    t.check(
        "when the control connection closes, every UDP stream ends and no socket is left",
        ended.iter().all(|r| {
            !matches!(
                r,
                Ok(Some(_)) | Err(std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut)
            )
        }) && after_all == before,
        (&ended, before, after_all),
    );
}

/// With `DOZE_UDP_IDLE=1`: a stream nobody uses is ended by the agent after its idle time (90 s).
fn idle(vm: &mut Vm, t: &mut Tally) {
    let mut udp = dial(vm, "echo", 7);
    udp.stream()
        .set_read_timeout(Some(Duration::from_secs(120)))
        .unwrap();
    std::thread::sleep(Duration::from_secs(20));
    udp.send(b"awake").unwrap();
    let woke = udp.recv().ok().flatten();
    let began = Instant::now();
    let end = udp.recv().map_err(|e| e.kind());
    let after = began.elapsed();
    println!("    an idle UDP stream was ended by the agent {after:?} after its last datagram");
    t.check(
        "an idle UDP stream ends 90 s after its last datagram (a datagram at 20 s put the end off)",
        woke.as_deref() == Some(b"awake".as_slice())
            && matches!(end, Ok(None))
            && (Duration::from_secs(89)..Duration::from_secs(93)).contains(&after),
        (&end, after),
    );
}

/// Step 5c: UDP by `dial`.
pub(crate) fn udp(
    vm: &mut Vm,
    net: &mut Net,
    (alpine, node_image): (&Image, &Image),
    t: &mut Tally,
) {
    net.network(vm, "udp", |_| {});
    let echo_server = node(net, vm, "echo", node_image, ECHO);
    let dns_server = node(net, vm, "dns", node_image, DNS);
    echo(vm, t);
    dns(vm, t);
    endings(vm, net, alpine, t);
    if std::env::var_os("DOZE_UDP_IDLE").is_some() {
        idle(vm, t);
    }
    net.stop(vm, "dns", &dns_server);
    net.stop(vm, "echo", &echo_server);
    let ticket = vm.ticket();
    let gone = vm.client.dial_udp("echo", 7, &ticket);
    t.check(
        "a container that is not running cannot be dialled over UDP",
        gone.is_err(),
        gone.err().map(|f| f.message),
    );
    net.nets.remove(&mut vm.client, "udp").unwrap();
}

/// `vmtest net-udp`: this part of `vmtest net` alone, in its own VM.
pub(crate) fn run(images: &[Image]) {
    let [alpine, node, _] = images else { panic!() };
    let mut vm = Vm::boot(&[alpine, node], 1024);
    let mut t = Tally::new();
    let mut net = Net::new(&mut vm);
    println!("UDP by dial");
    udp(&mut vm, &mut net, (alpine, node), &mut t);
    vm.shutdown();
    t.finish();
}
