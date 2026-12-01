//! The daemon's listeners. Every socket speaks both protocols: a connection whose first byte is `{` is the control
//! protocol (a JSON hello), anything else is HTTP (the Docker Engine API). So one listening socket is enough,
//! which is what lets launchd or systemd hold it while no daemon runs and hand it over as the daemon's standard
//! input (`--inherit`), with the Docker socket a second name for it.

use std::io::Read;
use std::os::unix::net::{UnixListener, UnixStream};
use std::sync::Arc;

use doze_fs::fs::Fs;

use crate::engine::Engine;

/// Serves one accepted connection on a thread of its own.
pub fn connection<F: Fs>(engine: &Arc<Engine<F>>, mut stream: UnixStream) {
    let engine = Arc::clone(engine);
    engine.busy();
    let spawned = std::thread::Builder::new()
        .name("client".into())
        .stack_size(512 * 1024)
        .spawn(move || {
            engine.wait_resumed(std::time::Duration::from_secs(30));
            let mut first = [0u8; 1];
            if matches!(stream.read(&mut first), Ok(1)) {
                if first == *b"{" {
                    crate::control::serve(&engine, stream, first.to_vec());
                } else {
                    crate::docker::serve(&engine, stream, first.to_vec());
                }
            }
            engine.idle();
        });
    if spawned.is_err() {
        // The thread could not be made: the connection is dropped, and the count taken above is given back.
    }
}

/// Accepts on `listener` until it fails (the daemon is exiting and has closed it).
pub fn accept<F: Fs>(engine: &Arc<Engine<F>>, listener: &UnixListener) {
    for stream in listener.incoming() {
        match stream {
            Ok(stream) => connection(engine, stream),
            Err(_) => break,
        }
    }
}
