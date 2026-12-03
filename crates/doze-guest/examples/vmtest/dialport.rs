//! `vmtest dial-port`: the agent's dial port (vsock 10242, `dial.sock` of the harness), with no request on the
//! control connection per connection: sessions to a published port, one after another on one connection, and
//! the refusals.

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::time::Duration;

use doze_containers_proto::frames::{Deframer, push_frame};
use doze_containers_proto::guest::{DIAL_CONNECTED, Frame, PortDial};
use doze_containers_proto::wire;
use doze_runspec::{ContainerRequest, HostPort, NetworkMode, PortMapping, Protocol};

use crate::net::{HTTP_SERVER, Net};
use crate::scenarios::Tally;
use crate::{Image, Vm, shell};

/// One session: the line, `request` as a frame and the end frame, then the answer: the reply's bytes, or the
/// refusal's message.
fn session(
    conn: &mut UnixStream,
    container: &str,
    port: u16,
    request: &[u8],
) -> Result<Vec<u8>, String> {
    waiting(conn, (container, port), 0, request)
}

/// A session whose port may take `wait_ms` to listen.
fn waiting(
    conn: &mut UnixStream,
    (container, port): (&str, u16),
    wait_ms: u64,
    request: &[u8],
) -> Result<Vec<u8>, String> {
    let mut out = wire::encode(&PortDial {
        container: container.to_owned(),
        port,
        wait_ms,
    })
    .map_err(|f| f.message)?;
    push_frame(&mut out, request);
    push_frame(&mut out, &[]);
    conn.write_all(&out).map_err(|e| e.to_string())?;
    let mut first = [0u8; 1];
    conn.read_exact(&mut first)
        .map_err(|e| format!("no answer: {e}"))?;
    if first[0] != DIAL_CONNECTED {
        let mut line = first.to_vec();
        let mut byte = [0u8; 1];
        while conn.read(&mut byte).map_err(|e| e.to_string())? == 1 && byte[0] != b'\n' {
            line.push(byte[0]);
        }
        return match wire::decode::<Frame>(&line) {
            Ok(Frame::Err { fault, .. }) => Err(fault.message),
            _ => Err(format!(
                "not an answer: {:?}",
                String::from_utf8_lossy(&line)
            )),
        };
    }
    let mut frames = Deframer::new();
    let mut reply = Vec::new();
    let mut chunk = vec![0u8; 64 * 1024];
    while !frames.ended() {
        let n = conn.read(&mut chunk).map_err(|e| e.to_string())?;
        if n == 0 {
            return Err("the connection ended before the end frame".into());
        }
        let used = frames
            .feed(&chunk[..n], |p| -> Result<(), ()> {
                reply.extend_from_slice(p);
                Ok(())
            })
            .map_err(|e| e.to_string())?
            .map_err(|()| "unreachable".to_owned())?;
        if used != n {
            return Err("bytes after the end frame".into());
        }
    }
    Ok(reply)
}

/// `vmtest dial-port`.
pub(crate) fn run(images: &[Image]) {
    let [alpine, ..] = images else { panic!() };
    let mut vm = Vm::boot(&[alpine], 1024);
    let mut t = Tally::new();
    let mut net = Net::new(&mut vm);
    net.network(&mut vm, "w", |_| {});
    let published = ContainerRequest {
        network_mode: NetworkMode::Named("w".into()),
        ports: vec![PortMapping {
            host_ip: None,
            host_port: HostPort::Fixed(18080),
            container_port: 80,
            protocol: Protocol::Tcp,
        }],
        ..shell(HTTP_SERVER)
    };
    let server = net.start(&mut vm, "site", alpine, &published);
    let quiet = net.start(
        &mut vm,
        "quiet",
        alpine,
        &ContainerRequest {
            network_mode: NetworkMode::Named("w".into()),
            ..shell(HTTP_SERVER)
        },
    );
    let mut conn = UnixStream::connect(vm.sockets.join("dial.sock"))
        .unwrap_or_else(|e| panic!("dial.sock (a harness built from this tree's boot.swift): {e}"));
    conn.set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let get = b"GET / HTTP/1.0\r\n\r\n";
    // The server may take a moment to listen.
    let mut first = session(&mut conn, "site", 80, get);
    for _ in 0..40 {
        if first.is_ok() {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
        conn = UnixStream::connect(vm.sockets.join("dial.sock")).unwrap();
        conn.set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        first = session(&mut conn, "site", 80, get);
    }
    let answered = |r: &Result<Vec<u8>, String>| {
        r.as_ref()
            .is_ok_and(|b| String::from_utf8_lossy(b).ends_with("hello from web\n"))
    };
    t.check(
        "a session to a published port is answered, and ends with the end frames",
        answered(&first),
        &first,
    );
    let mut again = Vec::new();
    for _ in 0..20 {
        again.push(session(&mut conn, "site", 80, get));
    }
    t.check(
        "the same connection carries the next 20 sessions, one after another",
        again.iter().all(answered),
        again.iter().filter(|r| !answered(r)).collect::<Vec<_>>(),
    );
    let unpublished = session(&mut conn, "site", 81, get);
    t.check(
        "a port the policy does not publish is refused by name, and the connection closed",
        unpublished
            .as_ref()
            .is_err_and(|m| m.contains("port 81 of site is not published")),
        &unpublished,
    );
    let mut after = [0u8; 1];
    t.check(
        "after a refusal the connection is closed",
        matches!(conn.read(&mut after), Ok(0) | Err(_)),
        "",
    );
    let mut other = UnixStream::connect(vm.sockets.join("dial.sock")).unwrap();
    other
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let stranger = session(&mut other, "quiet", 80, get);
    t.check(
        "a container that publishes nothing is not reached, though it listens",
        stranger
            .as_ref()
            .is_err_and(|m| m.contains("not published")),
        &stranger,
    );
    // Many connections at once, each a few sessions: the agent's threads and descriptors come and go.
    let path = vm.sockets.join("dial.sock");
    let workers: Vec<_> = (0..8)
        .map(|_| {
            let path = path.clone();
            std::thread::spawn(move || {
                let mut ok = 0;
                for _ in 0..25 {
                    let Ok(mut conn) = UnixStream::connect(&path) else {
                        continue;
                    };
                    let _ = conn.set_read_timeout(Some(Duration::from_secs(10)));
                    for _ in 0..4 {
                        if session(&mut conn, "site", 80, get)
                            .is_ok_and(|b| b.ends_with(b"hello from web\n"))
                        {
                            ok += 1;
                        }
                    }
                }
                ok
            })
        })
        .collect();
    let ok: usize = workers.into_iter().map(|w| w.join().unwrap_or(0)).sum();
    t.check(
        "800 sessions on 200 connections, 8 at once, all answered",
        ok == 800,
        ok,
    );
    // A container just started (woken) listens 1.5 s later: a session with a wait is answered once it does.
    let late = net.start(
        &mut vm,
        "late",
        alpine,
        &ContainerRequest {
            ports: vec![PortMapping {
                host_ip: None,
                host_port: HostPort::Fixed(18081),
                container_port: 80,
                protocol: Protocol::Tcp,
            }],
            ..ContainerRequest {
                network_mode: NetworkMode::Named("w".into()),
                ..shell(&format!("sleep 1.5; {HTTP_SERVER}"))
            }
        },
    );
    let began = std::time::Instant::now();
    let mut conn = UnixStream::connect(&path).unwrap();
    conn.set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let woke = waiting(&mut conn, ("late", 80), 5000, get);
    let took = began.elapsed();
    t.check(
        "a session with a wait of 5 s is answered once the port listens (about 1.5 s)",
        answered(&woke) && took >= Duration::from_millis(900) && took < Duration::from_secs(4),
        (&woke, took),
    );
    let mut conn = UnixStream::connect(&path).unwrap();
    conn.set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let never = waiting(&mut conn, ("late", 81), 400, get);
    t.check(
        "a port the policy does not publish is refused at once, wait or not",
        never.as_ref().is_err_and(|m| m.contains("not published")),
        &never,
    );
    net.stop(&mut vm, "late", &late);
    net.stop(&mut vm, "quiet", &quiet);
    net.stop(&mut vm, "site", &server);
    vm.shutdown();
    t.finish();
}
