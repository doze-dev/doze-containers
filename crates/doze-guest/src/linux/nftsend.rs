//! Sending a firewall batch to the kernel and reading what it says.
//!
//! The batch is one datagram on a `NETLINK_NETFILTER` socket. Every message in it asks for an acknowledgement,
//! so the kernel answers each with an `NLMSG_ERROR` carrying 0 or an errno, under the message's own sequence
//! number. A batch is a transaction: one refusal and nothing of it was applied.

use std::io::Read as _;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use doze_containers_proto::{ErrorCode, Fault};
use doze_runspec::net::Policy;
use rustix::event::{PollFd, PollFlags, poll};
use rustix::net::{
    AddressFamily, RecvFlags, SendFlags, SocketFlags, SocketType, recv, send, socket_with,
};
use serde::Deserialize;

use crate::linux::host;
use crate::nft::{self, Uplink};

const NLMSG_ERROR: u16 = 2;
/// How long the kernel may take over a batch. It answers in well under a millisecond; this is for a kernel
/// that never will.
const PATIENCE: Duration = Duration::from_secs(5);

fn number<const N: usize>(bytes: &[u8], at: usize) -> Option<[u8; N]> {
    bytes.get(at..at + N)?.try_into().ok()
}

/// The acknowledgements in what one `recv` returned: each one's sequence number and errno (0 for success).
fn acknowledgements(mut bytes: &[u8]) -> Vec<(u32, i32)> {
    let mut found = Vec::new();
    while let (Some(length), Some(kind), Some(seq)) =
        (number(bytes, 0), number(bytes, 4), number(bytes, 8))
    {
        let length = usize::try_from(u32::from_ne_bytes(length)).unwrap_or(0);
        if length < 16 || length > bytes.len() {
            break;
        }
        if let (NLMSG_ERROR, Some(error)) = (u16::from_ne_bytes(kind), number(bytes, 16)) {
            found.push((
                u32::from_ne_bytes(seq),
                i32::from_ne_bytes(error).saturating_neg(),
            ));
        }
        bytes = bytes.get((length + 3) & !3..).unwrap_or_default();
    }
    found
}

fn refusal(batch: &[u8], seq: u32, errno: i32) -> Fault {
    let all = nft::messages(batch);
    let place = all.iter().position(|(s, _, _)| *s == seq);
    let what = match place.and_then(|index| all.get(index).map(|m| (index, m))) {
        Some((index, (_, kind, name))) => {
            format!("message {} of {} ({kind} {name:?})", index + 1, all.len())
        }
        None => "a message it does not name".to_owned(),
    };
    let reason = std::io::Error::from_raw_os_error(errno);
    Fault::new(
        ErrorCode::Host,
        format!("the kernel refused the firewall rules at {what}: {reason}"),
    )
}

/// Sends one batch made by [`nft::batch`] or [`nft::remove_batch`] and waits for the kernel's verdict on it.
///
/// # Errors
/// The first message the kernel refused, by its place and kind, with the kernel's reason; nothing of the batch
/// was applied. Or no answer at all.
pub(crate) fn apply(batch: &[u8]) -> Result<(), Fault> {
    let failed = |what: &'static str| move |e: rustix::io::Errno| host(what, e);
    let socket = socket_with(
        AddressFamily::NETLINK,
        SocketType::RAW,
        SocketFlags::CLOEXEC,
        Some(rustix::net::netlink::NETFILTER),
    )
    .map_err(failed("opening a netfilter socket"))?;
    // An acknowledgement is 36 bytes and there is one per message; the default buffer holds about 5,000.
    let _ = rustix::net::sockopt::set_socket_recv_buffer_size(&socket, 4 << 20);
    send(&socket, batch, SendFlags::empty()).map_err(failed("sending the firewall rules"))?;
    let all = nft::messages(batch);
    // The last message that is answered: the one before the end of the batch.
    let last = all
        .len()
        .checked_sub(2)
        .and_then(|index| all.get(index))
        .map(|(seq, _, _)| *seq);
    let mut first_refusal = None;
    let started = Instant::now();
    let mut buffer = vec![0u8; 64 << 10];
    loop {
        let left = PATIENCE.saturating_sub(started.elapsed());
        let wait = rustix::time::Timespec {
            tv_sec: i64::try_from(left.as_secs()).unwrap_or(0),
            tv_nsec: i64::from(left.subsec_nanos()),
        };
        let ready = poll(&mut [PollFd::new(&socket, PollFlags::IN)], Some(&wait))
            .map_err(failed("waiting for the kernel"))?;
        if ready == 0 {
            let lost = Fault::new(
                ErrorCode::Host,
                "the kernel did not answer the firewall rules",
            );
            return Err(first_refusal.unwrap_or(lost));
        }
        let (read, _) = recv(&socket, &mut buffer[..], RecvFlags::empty())
            .map_err(failed("reading the kernel's answer"))?;
        for (seq, errno) in acknowledgements(buffer.get(..read).unwrap_or_default()) {
            if errno != 0 && first_refusal.is_none() {
                first_refusal = Some(refusal(batch, seq, errno));
            }
            // A refusal of the batch's first message (no permission) ends it there.
            if Some(seq) == last || (errno != 0 && all.first().is_some_and(|(s, _, _)| *s == seq)) {
                return first_refusal.map_or(Ok(()), Err);
            }
        }
    }
}

/// What `--nft-apply` reads.
#[derive(Deserialize)]
struct Request {
    policy: Policy,
    uplink: Uplink,
}

/// `doze-guest --nft-apply` (a policy and an uplink as JSON on standard input) and `--nft-apply remove`: the
/// firewall of the current network namespace, set or taken away. For the tests of the rules against a real
/// kernel; the agent itself calls [`apply`].
pub(crate) fn main(args: &[String]) -> ExitCode {
    let batch = if args.first().map(String::as_str) == Some("remove") {
        nft::remove_batch(1)
    } else {
        let mut text = String::new();
        let read = std::io::stdin()
            .read_to_string(&mut text)
            .map_err(|e| e.to_string());
        let request =
            read.and_then(|_| serde_json::from_str::<Request>(&text).map_err(|e| e.to_string()));
        match request {
            Ok(request) => nft::batch(&nft::ruleset(&request.policy, &request.uplink), 1),
            Err(error) => {
                eprintln!("doze-guest --nft-apply: {error}");
                return ExitCode::from(64);
            }
        }
    };
    match apply(&batch) {
        Ok(()) => {
            println!("ok");
            ExitCode::SUCCESS
        }
        Err(fault) => {
            println!("{}", fault.message);
            ExitCode::from(1)
        }
    }
}
