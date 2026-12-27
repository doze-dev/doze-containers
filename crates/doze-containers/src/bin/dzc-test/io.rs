//! `dzc-test`'s terminal side: a stream's bytes to and from this process's standard streams.

use std::io::{IsTerminal, Read, Write};
use std::os::unix::net::UnixStream;
use std::process::{Command, Stdio};
use std::thread::JoinHandle;

use doze_containers_client::Client;
use doze_containers_proto::StreamTicket;
use doze_containers_proto::control::Op;
use doze_session::unix::Waited;

fn stty(args: &[&str]) -> Option<String> {
    let tty = std::fs::File::open("/dev/tty").ok()?;
    let out = Command::new("stty")
        .args(args)
        .stdin(tty)
        .stderr(Stdio::null())
        .output()
        .ok()?;
    Some(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

/// Tells the engine this terminal's size.
pub(crate) fn resize(client: &mut Client, stream: &StreamTicket) {
    let Some(size) = stty(&["size"]) else {
        return;
    };
    let mut parts = size
        .split_whitespace()
        .filter_map(|p| p.parse::<u16>().ok());
    if let (Some(rows), Some(cols)) = (parts.next(), parts.next()) {
        let _ = client.call(Op::StreamResize {
            stream: stream.clone(),
            cols,
            rows,
        });
    }
}

/// Docker's frames, split onto standard output and standard error.
fn frames(mut stream: Waited) {
    let (mut out, mut err) = (std::io::stdout().lock(), std::io::stderr().lock());
    let mut head = [0u8; 8];
    let mut body = Vec::new();
    while stream.read_exact(&mut head).is_ok() {
        let size = u32::from_be_bytes([head[4], head[5], head[6], head[7]]) as usize;
        body.resize(size, 0);
        if stream.read_exact(&mut body).is_err() {
            break;
        }
        let _ = if head[0] == 2 {
            err.write_all(&body)
        } else {
            out.write_all(&body).and_then(|()| out.flush())
        };
    }
}

/// Carries a stream until its output ends: output to this process's standard output (and error, for a stream
/// without a terminal), standard input the other way when asked. With a terminal on both sides, this one is put
/// into raw mode for as long as the stream lasts.
pub(crate) fn carry(stream: UnixStream, stdin: bool, tty: bool) -> JoinHandle<()> {
    let saved = (tty && std::io::stdin().is_terminal())
        .then(|| stty(&["-g"]))
        .flatten();
    if saved.is_some() {
        let _ = stty(&["raw", "-echo"]);
    }
    if let (true, Ok(mut to_engine)) = (stdin, stream.try_clone()) {
        std::thread::spawn(move || {
            let mut chunk = [0u8; 8192];
            let mut input = std::io::stdin().lock();
            while let Ok(n) = input.read(&mut chunk) {
                if n == 0
                    || to_engine
                        .write_all(chunk.get(..n).unwrap_or_default())
                        .is_err()
                {
                    break;
                }
            }
            let _ = to_engine.shutdown(std::net::Shutdown::Write);
        });
    }
    let mut stream = Waited(stream);
    std::thread::spawn(move || {
        if tty {
            let _ = std::io::copy(&mut stream, &mut std::io::stdout().lock());
        } else {
            frames(stream);
        }
        if let Some(saved) = saved {
            let _ = stty(&[saved.as_str()]);
        }
    })
}
