//! Which of a container's ports serves web pages, found at the first connection to its `.doze` name: the listening
//! ports (from the guest kernel's `/proc/<pid>/net/tcp` and `tcp6` tables, the agent's `listening` answer) and what
//! each says to a probe (the engine sends it through the dial port). Pure: no I/O, so the engine and the agent share
//! it and it is fuzzed.
//!
//! The probe is a TLS client hello first: a TLS server answers with a record (a server hello, or an alert), and most
//! plain HTTP servers answer the stray bytes with an HTTP `400`, so one connection tells both apart. A port that says
//! neither gets a plain `GET` on a second connection (a server that closes on bytes it cannot read).

use doze_containers_proto::guest::Listeners;

/// The user agent of the probe's `GET`, so a container's log says who asked (OrbStack's is
/// `OrbStack-Server-Detection`).
pub const USER_AGENT: &str = "doze-port-detection";

/// The most bytes of an answer the probe looks at.
pub const ANSWER_BYTES: usize = 16;

/// What a port answered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Speaks {
    /// An HTTP response.
    Http,
    /// A TLS record: HTTPS (or something else over TLS).
    Https,
    /// Something else, or nothing.
    Other,
}

/// What the first bytes of an answer say.
// fuzz:parser fuzz_webprobe
#[must_use]
pub fn classify(answer: &[u8]) -> Speaks {
    match answer {
        // A handshake record (a server hello) or an alert, of any TLS version (the record's major version is 3).
        [0x16 | 0x15, 0x03, ..] => Speaks::Https,
        _ if answer.starts_with(b"HTTP/") => Speaks::Http,
        _ => Speaks::Other,
    }
}

/// The probe's plain request.
#[must_use]
pub fn http_request(host: &str) -> Vec<u8> {
    format!("GET / HTTP/1.0\r\nHost: {host}\r\nUser-Agent: {USER_AGENT}\r\nAccept: */*\r\n\r\n")
        .into_bytes()
}

/// A TLS client hello a server of TLS 1.2 or 1.3 answers: with its own hello, or with an alert. Its random and key
/// share are fixed bytes: the handshake goes no further than the server's first record.
#[must_use]
pub fn tls_client_hello(host: &str) -> Vec<u8> {
    let mut ext = Vec::new();
    let name = host.as_bytes();
    if let Ok(n) = u16::try_from(name.len()) {
        // server_name: a list of one host name.
        extension(
            &mut ext,
            0x0000,
            &[&(n + 3).to_be_bytes(), &[0], &n.to_be_bytes(), name],
        );
    }
    // supported_groups: x25519, secp256r1, secp384r1.
    extension(&mut ext, 0x000a, &[&[0, 6, 0, 0x1d, 0, 0x17, 0, 0x18]]);
    // ec_point_formats: uncompressed.
    extension(&mut ext, 0x000b, &[&[1, 0]]);
    // signature_algorithms: ecdsa_secp256r1_sha256, rsa_pss_rsae_sha256, rsa_pkcs1_sha256, ecdsa_secp384r1_sha384,
    // rsa_pss_rsae_sha384, rsa_pkcs1_sha384, rsa_pkcs1_sha1.
    let sigs = [4u8, 3, 8, 4, 4, 1, 5, 3, 8, 5, 5, 1, 2, 1];
    extension(&mut ext, 0x000d, &[&[0, 14], &sigs]);
    // supported_versions: TLS 1.3, 1.2.
    extension(&mut ext, 0x002b, &[&[4, 3, 4, 3, 3]]);
    // key_share: one x25519 share.
    extension(&mut ext, 0x0033, &[&[0, 36, 0, 0x1d, 0, 32], &[0x42; 32]]);
    let suites: [u8; 18] = [
        0x13, 0x01, 0x13, 0x02, 0x13, 0x03, 0xc0, 0x2b, 0xc0, 0x2f, 0xc0, 0x2c, 0xc0, 0x30, 0xcc,
        0xa9, 0xcc, 0xa8,
    ];
    let mut body = vec![0x03, 0x03];
    body.extend_from_slice(&[0x5a; 32]);
    body.push(0); // no session id
    body.extend_from_slice(&u16_len(suites.len()));
    body.extend_from_slice(&suites);
    body.extend_from_slice(&[1, 0]); // compression: none
    body.extend_from_slice(&u16_len(ext.len()));
    body.extend_from_slice(&ext);
    let mut hello = vec![0x01];
    hello.extend_from_slice(&u24_len(body.len()));
    hello.extend_from_slice(&body);
    let mut record = vec![0x16, 0x03, 0x01];
    record.extend_from_slice(&u16_len(hello.len()));
    record.extend_from_slice(&hello);
    record
}

fn extension(out: &mut Vec<u8>, kind: u16, parts: &[&[u8]]) {
    let len: usize = parts.iter().map(|p| p.len()).sum();
    out.extend_from_slice(&kind.to_be_bytes());
    out.extend_from_slice(&u16_len(len));
    for p in parts {
        out.extend_from_slice(p);
    }
}

fn u16_len(n: usize) -> [u8; 2] {
    u16::try_from(n).unwrap_or(u16::MAX).to_be_bytes()
}

fn u24_len(n: usize) -> [u8; 3] {
    let [_, a, b, c] = u32::try_from(n).unwrap_or(0).to_be_bytes();
    [a, b, c]
}

/// The listening ports of a `/proc/net/tcp` or `tcp6` table (from the guest's own kernel), not those bound to
/// loopback alone: the fourth column is the state (`0A`, listen), the second `ADDRESS:PORT` in hexadecimal, the
/// address in the kernel's byte order (127.0.0.1 is `0100007F` on the little-endian machines the guest runs on).
#[must_use]
pub fn listening(table: &str) -> Vec<u16> {
    sockets(table)
        .filter_map(|(port, at)| (at == At::Open).then_some(port))
        .collect()
}

/// The listening ports of a container's `tcp` and `tcp6` tables, split: those on every address or one of its
/// interfaces', and those on its loopback alone (a port listened on both ways is in the first only). Each lowest
/// first, once, at most `most`. The agent's own listeners in the container's namespace, on 127.0.0.11 (its DNS
/// server and the road to the Mac, `linux/net/dns`), are in neither: they are doze's, not the container's.
#[must_use]
pub fn listeners(tables: &[&str], most: usize) -> Listeners {
    let all: Vec<(u16, bool)> = tables
        .iter()
        .flat_map(|t| sockets(t))
        .filter(|(_, at)| *at != At::Agent)
        .map(|(port, at)| (port, at == At::Loopback))
        .collect();
    let mut open: Vec<u16> = all.iter().filter(|(_, lo)| !lo).map(|(p, _)| *p).collect();
    open.sort_unstable();
    open.dedup();
    let mut loopback: Vec<u16> = all
        .iter()
        .filter(|(p, lo)| *lo && !open.contains(p))
        .map(|(p, _)| *p)
        .collect();
    loopback.sort_unstable();
    loopback.dedup();
    open.truncate(most);
    loopback.truncate(most);
    Listeners { open, loopback }
}

/// Where a listening socket is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum At {
    /// Every address, or one of the container's interfaces.
    Open,
    /// Its loopback alone.
    Loopback,
    /// 127.0.0.11: the agent's own, in the container's namespace.
    Agent,
}

/// The agent's own address in a container's namespace, as a table writes it.
const AGENT: &str = "0B00007F";

/// Each listening socket of a table: its port, and where it is.
fn sockets(table: &str) -> impl Iterator<Item = (u16, At)> + '_ {
    table.lines().skip(1).filter_map(|line| {
        let mut cols = line.split_whitespace();
        let local = cols.nth(1)?;
        let state = cols.nth(1)?;
        let (addr, port) = local.rsplit_once(':')?;
        if state != "0A" {
            return None;
        }
        let at = if addr.eq_ignore_ascii_case(AGENT) {
            At::Agent
        } else if loopback(addr) {
            At::Loopback
        } else {
            At::Open
        };
        Some((u16::from_str_radix(port, 16).ok()?, at))
    })
}

/// Whether a table's address is loopback: 127.x.y.z, `::1`, or `::ffff:127.x.y.z`.
fn loopback(addr: &str) -> bool {
    let a = addr.to_ascii_uppercase();
    match a.len() {
        8 => a.ends_with("7F"),
        32 => {
            a == "00000000000000000000000001000000"
                || (a.starts_with("0000000000000000FFFF0000") && a.ends_with("7F"))
        }
        _ => false,
    }
}

/// The ports people serve web pages on, in the order one is tried.
pub const WEB: &[u16] = &[
    80, 8080, 3000, 8000, 5000, 4000, 5173, 8888, 4200, 9000, 443, 8443,
];

/// The order a container's ports are probed in: those a label or the image names first, in their order, then the
/// web ports people use, then the rest from the lowest; each once, at most `most`.
#[must_use]
pub fn probe_order(listening: &[u16], first: &[u16], most: usize) -> Vec<u16> {
    let mut rest: Vec<u16> = listening.to_vec();
    rest.sort_unstable();
    let mut out: Vec<u16> = Vec::new();
    let candidates = first
        .iter()
        .chain(WEB.iter())
        .filter(|p| listening.contains(p))
        .chain(rest.iter());
    for p in candidates {
        if out.len() == most {
            break;
        }
        if !out.contains(p) {
            out.push(*p);
        }
    }
    out
}

#[cfg(test)]
#[path = "webprobe_tests.rs"]
mod tests;
