//! This machine's trust store, for the registries' TLS.
//!
//! On macOS reading it is the heaviest thing a pull does to the daemon's memory: rustls-native-certs asks the
//! Security framework for each root's trust settings, and the framework parses the whole trust-settings property
//! list again for every root (158 times on a stock Mac, about 60 MB of allocations, most under 1 KiB). Measured on
//! macOS 27: the daemon's footprint went from 2.3 to 7.4 MB for that read alone, and was still 6.1 MB five minutes
//! later; the allocator keeps the freed pages, and `malloc_zone_pressure_relief` gives none of them back. So the
//! daemon has a child read it ([`FLAG`]): the child prints the roots and exits, and the daemon keeps only the
//! certificates (about 200 KB). If the child cannot, the daemon reads the store itself, as it did before.

use std::io::{self, Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

use doze_dial::ureq::tls::Certificate;

/// The daemon's flag that prints this machine's trust roots to standard output (each a 4-byte big-endian length,
/// then the certificate's DER) and exits.
pub const FLAG: &str = "--print-trust-roots";

/// The most a child is waited for: the Security framework takes about 100 ms.
const WAIT: Duration = Duration::from_secs(20);

/// The most bytes of roots taken from a child: a stock Mac's are about 200 KB.
const MAX_BYTES: u64 = 16 << 20;

/// This machine's trust roots, read here.
#[must_use]
pub fn native() -> Vec<Certificate<'static>> {
    rustls_native_certs::load_native_certs()
        .certs
        .iter()
        .map(|c| Certificate::from_der(c.as_ref()).to_owned())
        .collect()
}

/// Writes this machine's trust roots to `out` as [`FLAG`] says.
///
/// # Errors
/// Writing fails.
pub fn print(out: &mut impl Write) -> io::Result<()> {
    out.write_all(&encode(&native()))?;
    out.flush()
}

fn encode(certs: &[Certificate<'_>]) -> Vec<u8> {
    let mut bytes = Vec::new();
    for cert in certs {
        let der = cert.der();
        let Ok(len) = u32::try_from(der.len()) else {
            continue;
        };
        bytes.extend_from_slice(&len.to_be_bytes());
        bytes.extend_from_slice(der);
    }
    bytes
}

/// What [`print`] wrote; `None` if it is cut short or empty (a machine always has roots).
fn decode(mut bytes: &[u8]) -> Option<Vec<Certificate<'static>>> {
    let mut certs = Vec::new();
    while !bytes.is_empty() {
        let (len, rest) = bytes.split_first_chunk::<4>()?;
        let len = usize::try_from(u32::from_be_bytes(*len)).ok()?;
        let (der, rest) = (rest.get(..len)?, rest.get(len..)?);
        certs.push(Certificate::from_der(der).to_owned());
        bytes = rest;
    }
    (!certs.is_empty()).then_some(certs)
}

/// This machine's trust roots, read by `program FLAG` when one is given and it answers, else here.
#[must_use]
pub fn load(program: Option<&Path>) -> Vec<Certificate<'static>> {
    match program.and_then(from_child) {
        Some(certs) => certs,
        None => native(),
    }
}

/// The roots `program FLAG` prints; `None` if it fails, says nothing a reader can use, or takes longer than
/// [`WAIT`] (it is then killed).
fn from_child(program: &Path) -> Option<Vec<Certificate<'static>>> {
    let mut child = Command::new(program)
        .arg(FLAG)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut stdout = child.stdout.take()?;
    let (tx, rx) = std::sync::mpsc::channel();
    let reading = std::thread::Builder::new()
        .name("trust-roots".into())
        .stack_size(64 * 1024)
        .spawn(move || {
            let mut bytes = Vec::new();
            let read = (&mut stdout).take(MAX_BYTES).read_to_end(&mut bytes);
            let _ = tx.send(read.map(|_| bytes));
        });
    let bytes = match reading.ok().and_then(|_| rx.recv_timeout(WAIT).ok()) {
        Some(Ok(bytes)) => bytes,
        _ => {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
    };
    let status = child.wait().ok()?;
    status.success().then(|| decode(&bytes)).flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roots_survive_the_trip_through_a_child() {
        let certs = vec![
            Certificate::from_der(b"first").to_owned(),
            Certificate::from_der(&[0u8; 300]).to_owned(),
        ];
        let back = decode(&encode(&certs)).unwrap();
        assert_eq!(back.len(), 2);
        assert_eq!(back[0].der(), b"first");
        assert_eq!(back[1].der(), &[0u8; 300][..]);
    }

    #[test]
    fn what_a_child_cut_short_is_not_taken() {
        let whole = encode(&[Certificate::from_der(b"a certificate").to_owned()]);
        for cut in 0..whole.len() {
            assert!(decode(&whole[..cut]).is_none(), "cut at {cut}");
        }
        assert!(decode(&[0, 0, 0, 9, 1, 2]).is_none());
    }

    #[test]
    fn a_program_that_fails_or_says_nothing_leaves_the_store_to_be_read_here() {
        assert!(from_child(Path::new("/usr/bin/false")).is_none());
        assert!(from_child(Path::new("/usr/bin/true")).is_none());
        assert!(from_child(Path::new("/nonexistent/doze-containersd")).is_none());
    }
}
