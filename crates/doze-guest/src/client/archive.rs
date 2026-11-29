//! The engine's side of a container's files: an archive read out or written in over a stream connection of
//! its own, as `archive-get`, `archive-put`, `export` and `changes` have it.

use std::io::{Read, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use doze_containers_proto::guest::{Answer, Change, Frame, Op, PathStat};
use doze_containers_proto::{ErrorCode, Fault, StreamTicket, wire};

use super::{Client, gone};

/// Tickets for archives, numbered so that no two are the same.
static NEXT: AtomicU64 = AtomicU64::new(1);

fn ticket() -> StreamTicket {
    StreamTicket(format!("archive.{}", NEXT.fetch_add(1, Ordering::Relaxed)))
}

impl Client {
    /// Everything the agent sends on `conn`, to its end. The read looks again every so often (`LOOK_AGAIN`
    /// has the reason) and gives up when nothing has come for as long as the client's patience.
    fn read_to_end(&self, conn: &mut UnixStream) -> Result<Vec<u8>, Fault> {
        let what = "reading from an archive's stream";
        let _ = conn.set_read_timeout(Some(super::LOOK_AGAIN));
        let mut bytes = Vec::new();
        let mut buffer = vec![0u8; 256 * 1024];
        let mut quiet_since = Instant::now();
        loop {
            match conn.read(&mut buffer) {
                Ok(0) => return Ok(bytes),
                Ok(count) => {
                    bytes.extend_from_slice(buffer.get(..count).unwrap_or_default());
                    quiet_since = Instant::now();
                }
                Err(e) if super::only_waiting(&e) && quiet_since.elapsed() < self.patience => {}
                Err(e) => return Err(gone(what, e)),
            }
        }
    }

    /// Everything the agent sends on the stream of `ticket`, to its end.
    fn read_stream(&mut self, ticket: &StreamTicket) -> Result<Vec<u8>, Fault> {
        let mut conn = self.claim(ticket)?;
        self.read_to_end(&mut conn)
    }

    /// What is at `path` in a container.
    ///
    /// # Errors
    /// The agent's fault.
    pub fn archive_stat(&mut self, container: &str, path: &str) -> Result<PathStat, Fault> {
        let op = Op::ArchiveStat {
            container: container.to_owned(),
            path: path.to_owned(),
        };
        match self.call(op)? {
            Answer::Path(stat) => Ok(stat),
            other => Err(gone(
                "archive-stat",
                format!("an unexpected answer: {other:?}"),
            )),
        }
    }

    /// Reads `path` out of a container: what is there, and the tar archive of it.
    ///
    /// # Errors
    /// The agent's fault; or an archive that was cut short (it has no end marker).
    pub fn archive_get(
        &mut self,
        container: &str,
        path: &str,
    ) -> Result<(PathStat, Vec<u8>), Fault> {
        let stdio = ticket();
        let op = Op::ArchiveGet {
            container: container.to_owned(),
            path: path.to_owned(),
            stdio: stdio.clone(),
        };
        let Answer::Path(stat) = self.call(op)? else {
            return Err(gone("archive-get", "an unexpected answer"));
        };
        let tar = whole(self.read_stream(&stdio)?)?;
        Ok((stat, tar))
    }

    /// Reads a container's whole root out as a tar archive.
    ///
    /// # Errors
    /// The agent's fault; or an archive that was cut short.
    pub fn export(&mut self, container: &str) -> Result<Vec<u8>, Fault> {
        let stdio = ticket();
        self.call(Op::Export {
            container: container.to_owned(),
            stdio: stdio.clone(),
        })?;
        whole(self.read_stream(&stdio)?)
    }

    /// Unpacks the tar archive `tar` into the directory `path` of a container. `options` are Docker's
    /// `noOverwriteDirNonDir`, and the user to give everything to.
    ///
    /// # Errors
    /// The agent's fault, from the request or from the unpacking.
    pub fn archive_put(
        &mut self,
        container: &str,
        path: &str,
        tar: &[u8],
        options: (bool, Option<&str>),
    ) -> Result<(), Fault> {
        let stdio = ticket();
        self.call(Op::ArchivePut {
            container: container.to_owned(),
            path: path.to_owned(),
            stdio: stdio.clone(),
            no_overwrite_dir_non_dir: options.0,
            chown: options.1.map(str::to_owned),
        })?;
        let what = "writing an archive";
        let mut conn = self.claim(&stdio)?;
        // An agent that has refused an entry reads the rest and throws it away, so the write always ends.
        conn.write_all(tar).map_err(|e| gone(what, e))?;
        conn.shutdown(Shutdown::Write).map_err(|e| gone(what, e))?;
        let line = self.read_to_end(&mut conn)?;
        match wire::decode::<Frame>(line.strip_suffix(b"\n").unwrap_or(&line)) {
            Ok(Frame::Ok { .. }) => Ok(()),
            Ok(Frame::Err { fault, .. }) => Err(fault),
            _ => Err(gone(what, "the agent did not say how it went")),
        }
    }

    /// How a container differs from its image; over a stream of its own when `streamed`.
    ///
    /// # Errors
    /// The agent's fault.
    pub fn changes(&mut self, container: &str, streamed: bool) -> Result<Vec<Change>, Fault> {
        let stdio = streamed.then(ticket);
        let op = Op::Changes {
            container: container.to_owned(),
            stdio: stdio.clone(),
        };
        match (self.call(op)?, stdio) {
            (Answer::Changes(all), None) => Ok(all),
            (Answer::Done {}, Some(stdio)) => {
                let lines = self.read_stream(&stdio)?;
                let each = lines.split(|b| *b == b'\n').filter(|line| !line.is_empty());
                each.map(wire::decode::<Change>).collect()
            }
            (other, _) => Err(gone("changes", format!("an unexpected answer: {other:?}"))),
        }
    }
}

/// An archive that has its end marker: the two blocks of zeros that a transfer cut short lacks.
fn whole(tar: Vec<u8>) -> Result<Vec<u8>, Fault> {
    let ended = tar.len() >= 1024 && tar.iter().rev().take(1024).all(|b| *b == 0);
    if ended {
        Ok(tar)
    } else {
        let message = format!("the archive was cut short after {} bytes", tar.len());
        Err(Fault::new(ErrorCode::Host, message))
    }
}
