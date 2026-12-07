//! A relay of HTTP/2 between real peers, to check this crate against them:
//!
//! ```sh
//! relay LISTEN.sock UPSTREAM.sock      # each connection to LISTEN.sock is relayed to UPSTREAM.sock
//! ```
//!
//! With a `buildkitd` listening on UPSTREAM.sock, `buildctl --addr unix://LISTEN.sock ...` and
//! `docker buildx create --driver remote unix://LISTEN.sock` then speak through this crate both ways: it is
//! grpc-go's server to them and grpc-go's client to buildkitd. `spikes/e0-containers/buildkit/h2-peers.sh`
//! runs it.
#![allow(unreachable_pub)]

mod pair;

#[cfg(unix)]
fn main() -> std::io::Result<()> {
    use std::net::Shutdown;
    use std::os::unix::net::{UnixListener, UnixStream};

    let args: Vec<String> = std::env::args().skip(1).collect();
    let [listen, upstream] = args.as_slice() else {
        eprintln!("usage: relay LISTEN.sock UPSTREAM.sock");
        std::process::exit(2);
    };
    let _ = std::fs::remove_file(listen);
    let listener = UnixListener::bind(listen)?;
    eprintln!("relay: {listen} -> {upstream}");
    for (n, client) in listener.incoming().enumerate() {
        let client = client?;
        let upstream = upstream.clone();
        std::thread::spawn(move || {
            let run = || -> std::io::Result<(String, String)> {
                let server = UnixStream::connect(&upstream)?;
                let (cw, sw, c2, s2) = (
                    client.try_clone()?,
                    server.try_clone()?,
                    client.try_clone()?,
                    server.try_clone()?,
                );
                Ok(pair::relay(
                    (client, cw),
                    (server, sw),
                    || drop(c2.shutdown(Shutdown::Both)),
                    || drop(s2.shutdown(Shutdown::Both)),
                ))
            };
            match run() {
                Ok((client, server)) => {
                    eprintln!("relay: connection {n}: client {client}; server {server}")
                }
                Err(e) => eprintln!("relay: connection {n}: {e}"),
            }
        });
    }
    Ok(())
}

#[cfg(not(unix))]
fn main() {}
