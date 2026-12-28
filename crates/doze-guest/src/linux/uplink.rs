//! The VM's own interface: brought up, given the last boot's address at once when the engine names it
//! (`uplink/hint.rs`), given an address by DHCP, and kept (the lease is renewed).
//!
//! This runs on a thread of its own from the first moment of the boot and holds nothing else up: the agent is
//! ready for the engine whether or not the lease has arrived. What the lease says (address, router,
//! resolvers) is kept where the rest of the agent reads it; the resolvers are where containers' questions go
//! when the plan names no others.
//!
//! Retransmission: a DISCOVER or REQUEST that is not answered is sent again every 25 ms for the first 200 ms,
//! then after 50 ms, 100, 200 and so on to 3.2 s between tries, for 20 s in all. The short steps at the
//! start are for what was measured under Virtualization.framework: the host's side of a new VM's network
//! answers nothing for its first 130 to 260 ms and then answers in under a millisecond, so the lease arrives
//! one short step after the host is ready and not one long step after. A reply to an earlier copy of the same
//! packet is as good as any (same exchange id); a reply of the wrong kind for the state (a late OFFER while
//! waiting for the ACK) is passed over.

use std::io;
use std::net::{Ipv4Addr, SocketAddrV4};
use std::os::fd::{AsFd, OwnedFd};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use rustix::event::{PollFd, PollFlags, poll};
use rustix::net::sockopt::{set_socket_broadcast, set_socket_reuseaddr};
use rustix::net::{
    AddressFamily, RecvFlags, SendFlags, SocketFlags, SocketType, bind, ipproto, recv, sendto,
    socket_with,
};
use rustix::time::Timespec;

use crate::dhcp::{self, CLIENT_PORT, Kind, Lease, SERVER_PORT};
use crate::linux::log;
use crate::linux::nl::Rtnl;
use crate::netlink::replies::Link;
use crate::netlink::rtnl::{self, Change};
use crate::sys;

mod hint;

/// What is known of the VM's own interface.
#[derive(Debug, Clone, Default)]
pub(crate) struct State {
    /// The interface's name; empty when the VM has none.
    pub interface: String,
    /// The lease, once there is one.
    pub lease: Option<Lease>,
    /// How long the first lease took, from the first DISCOVER to the address being set.
    pub took: Option<Duration>,
    /// When the DHCP client began: a DNS question asked in its first moments waits for the lease (`net/dns.rs`).
    pub began: Option<Instant>,
    /// Why there is no lease, when the client gave up.
    pub failed: Option<String>,
}

/// The uplink's state, shared with whoever asks.
pub(crate) type Shared = Arc<Mutex<State>>;

/// The router (the Mac, in the VM) for whoever needs it at a container's start: the lease's, else the last
/// boot's from the kernel's command line (put on the interface in the boot's first moments, which a container
/// started at once can come before), else, in the first second of the DHCP client, the lease when it comes (the
/// very first boot: 130 to 260 ms). `None` for a VM with no network, or none answering.
pub(crate) fn router(shared: &Shared) -> Option<Ipv4Addr> {
    let hinted = || {
        let line = std::fs::read_to_string("/proc/cmdline").ok()?;
        hint::from_cmdline(&line)?.router
    };
    let mut hint_read = false;
    let asked = Instant::now();
    loop {
        let (router, waiting) = {
            let state = shared.lock().unwrap_or_else(PoisonError::into_inner);
            let router = state.lease.as_ref().and_then(|l| l.router);
            let early = state
                .began
                .is_none_or(|b| b.elapsed() < Duration::from_secs(1));
            let waiting = early
                && asked.elapsed() < Duration::from_secs(1)
                && state.lease.is_none()
                && state.failed.is_none();
            (router, waiting)
        };
        if router.is_some() {
            return router;
        }
        if !std::mem::replace(&mut hint_read, true)
            && let Some(router) = hinted()
        {
            return Some(router);
        }
        if !waiting {
            return None;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn random_u32() -> u32 {
    let mut bytes = [0u8; 4];
    // The kernel's generator; before it is seeded this still gives numbers nobody else on the link has.
    let _ = rustix::rand::getrandom(&mut bytes, rustix::rand::GetRandomFlags::INSECURE);
    u32::from_ne_bytes(bytes)
}

fn open_socket(interface: &str) -> io::Result<OwnedFd> {
    let socket = socket_with(
        AddressFamily::INET,
        SocketType::DGRAM,
        SocketFlags::CLOEXEC,
        Some(ipproto::UDP),
    )?;
    set_socket_reuseaddr(&socket, true)?;
    set_socket_broadcast(&socket, true)?;
    sys::bind_to_device(socket.as_fd(), interface)?;
    bind(
        &socket,
        &SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, CLIENT_PORT),
    )?;
    Ok(socket)
}

/// Sends `packet` to `to` and waits for a reply of this exchange, sending again on the schedule above.
fn exchange(
    socket: &OwnedFd,
    packet: &[u8],
    to: Ipv4Addr,
    (xid, mac): (u32, [u8; 6]),
    wanted: &[Kind],
) -> io::Result<(Kind, Lease)> {
    let give_up = Instant::now() + Duration::from_secs(20);
    let mut wait = Duration::from_millis(25);
    let began = Instant::now();
    let mut buffer = [0u8; 1500];
    loop {
        sendto(
            socket,
            packet,
            SendFlags::empty(),
            &SocketAddrV4::new(to, SERVER_PORT),
        )?;
        let again = Instant::now() + wait;
        loop {
            let left = again.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            let timeout = Timespec {
                tv_sec: 0,
                tv_nsec: i64::from(left.subsec_nanos()).max(1)
                    + i64::try_from(left.as_secs()).unwrap_or(0) * 1_000_000_000,
            };
            let timeout = Timespec {
                tv_sec: timeout.tv_nsec / 1_000_000_000,
                tv_nsec: timeout.tv_nsec % 1_000_000_000,
            };
            let mut fds = [PollFd::new(socket, PollFlags::IN)];
            if poll(&mut fds, Some(&timeout))? == 0 {
                break;
            }
            let (read, _) = recv(socket, &mut buffer, RecvFlags::empty())?;
            match dhcp::parse(buffer.get(..read).unwrap_or_default(), xid, mac) {
                Some(reply) if wanted.contains(&reply.0) => return Ok(reply),
                _ => {}
            }
        }
        if Instant::now() >= give_up {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "no DHCP server answered in 20 s",
            ));
        }
        if began.elapsed() >= Duration::from_millis(200) {
            wait = (wait * 2).min(Duration::from_millis(3200));
        }
    }
}

/// DISCOVER, OFFER, REQUEST, ACK. A NAK starts it again, a few times.
fn acquire(socket: &OwnedFd, mac: [u8; 6]) -> io::Result<Lease> {
    for _ in 0..4 {
        let xid = random_u32();
        let began = Instant::now();
        let (kind, offer) = exchange(
            socket,
            &dhcp::discover(xid, mac),
            Ipv4Addr::BROADCAST,
            (xid, mac),
            &[Kind::Offer],
        )?;
        let offered = began.elapsed();
        if kind != Kind::Offer {
            continue;
        }
        let (kind, lease) = exchange(
            socket,
            &dhcp::request(xid, mac, &offer),
            Ipv4Addr::BROADCAST,
            (xid, mac),
            &[Kind::Ack, Kind::Nak],
        )?;
        if kind == Kind::Ack {
            let acknowledged = began.elapsed().saturating_sub(offered);
            log(&format!(
                "DHCP: OFFER {offered:?} after the first DISCOVER, ACK {acknowledged:?} after the REQUEST"
            ));
            return Ok(lease);
        }
    }
    Err(io::Error::other("the DHCP server refused every request"))
}

/// Gives the interface the lease's address and the default route through its router.
fn apply(rtnl: &mut Rtnl, link: &Link, lease: &Lease, before: Option<&Lease>) -> io::Result<()> {
    if before.is_some_and(|old| {
        old.address == lease.address && old.prefix == lease.prefix && old.router == lease.router
    }) {
        return Ok(());
    }
    if let Some(old) = before {
        let _ = rtnl.call(|seq| rtnl::del_address(seq, link.index, old.address.into(), old.prefix));
        // The old default route may outlive its address (it names no source): taken away, so the new one is made.
        let _ = rtnl.call(|seq| rtnl::del_default_route(seq, false));
    }
    rtnl.call(|seq| rtnl::new_address(seq, link.index, lease.address.into(), lease.prefix))?;
    if let Some(mtu) = lease.mtu {
        let _ = rtnl.call(|seq| {
            rtnl::set_link(
                seq,
                link.index,
                &Change {
                    mtu: Some(u32::from(mtu)),
                    ..Change::default()
                },
            )
        });
    }
    if let Some(router) = lease.router {
        rtnl.call(|seq| rtnl::new_route(seq, None, router.into(), link.index))?;
    }
    Ok(())
}

/// The last boot's lease, from the kernel's command line, put on the interface now (`uplink/hint.rs`): what is
/// on the interface, or none.
fn hinted(rtnl: &mut Rtnl, link: &Link) -> Option<Lease> {
    let line = std::fs::read_to_string("/proc/cmdline").ok()?;
    let lease = hint::from_cmdline(&line)?;
    hint::probe_fast(&link.name, true);
    match apply(rtnl, link, &lease, None) {
        Ok(()) => {
            log(&format!(
                "{}: {}/{} router {:?} from the last boot, until DHCP answers",
                link.name, lease.address, lease.prefix, lease.router
            ));
            Some(lease)
        }
        Err(why) => {
            log(&format!(
                "{}: the last boot's lease could not be put on: {why}",
                link.name
            ));
            hint::probe_fast(&link.name, false);
            let _ = rtnl
                .call(|seq| rtnl::del_address(seq, link.index, lease.address.into(), lease.prefix));
            None
        }
    }
}

fn first_ethernet(rtnl: &mut Rtnl) -> io::Result<Option<Link>> {
    let links = rtnl.links()?;
    Ok(links
        .into_iter()
        .find(|l| l.name != "lo" && l.kind.is_empty() && l.mac.is_some()))
}

fn run(shared: &Shared) -> io::Result<()> {
    let began = Instant::now();
    let mut rtnl = Rtnl::open()?;
    let Some(link) = first_ethernet(&mut rtnl)? else {
        // A VM started without a network device: said once, as the reason there is no lease.
        let links: Vec<String> = rtnl.links()?.into_iter().map(|l| l.name).collect();
        return Err(io::Error::other(format!(
            "the VM has no network device (interfaces: {})",
            links.join(", ")
        )));
    };
    let mac = link.mac.unwrap_or_default();
    shared
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .interface
        .clone_from(&link.name);
    rtnl.call(|seq| {
        rtnl::set_link(
            seq,
            link.index,
            &Change {
                up: Some(true),
                ..Change::default()
            },
        )
    })?;
    let socket = open_socket(&link.name)?;
    let mut held = hinted(&mut rtnl, &link);
    let mut fast = held.is_some();
    loop {
        let lease = acquire(&socket, mac)?;
        apply(&mut rtnl, &link, &lease, held.as_ref())?;
        if std::mem::take(&mut fast) {
            hint::probe_fast(&link.name, false);
        }
        {
            let mut state = shared.lock().unwrap_or_else(PoisonError::into_inner);
            if state.took.is_none() {
                state.took = Some(began.elapsed());
                log(&format!(
                    "{}: {}/{} from {} in {:?}, router {:?}, resolvers {:?}, lease {} s",
                    link.name,
                    lease.address,
                    lease.prefix,
                    lease.server,
                    began.elapsed(),
                    lease.router,
                    lease.dns,
                    lease.lease_seconds
                ));
            }
            state.lease = Some(lease.clone());
            state.failed = None;
        }
        held = Some(keep(&socket, mac, lease, shared));
    }
}

/// Holds a lease: sleeps to its renewal time, asks the server again, and goes on for as long as the server
/// says yes. Returns the lease as it was when the server said no or stopped answering and the lease ran out.
fn keep(socket: &OwnedFd, mac: [u8; 6], mut lease: Lease, shared: &Shared) -> Lease {
    loop {
        std::thread::sleep(Duration::from_secs(u64::from(lease.renew_seconds)));
        let xid = random_u32();
        match exchange(
            socket,
            &dhcp::renew(xid, mac, &lease),
            lease.server,
            (xid, mac),
            &[Kind::Ack, Kind::Nak],
        ) {
            Ok((Kind::Ack, renewed)) if renewed.address == lease.address => {
                lease = renewed;
                shared.lock().unwrap_or_else(PoisonError::into_inner).lease = Some(lease.clone());
            }
            Ok(_) => return lease,
            Err(_) => {
                // Not answered: the address is ours until the lease ends. Try once more near its end.
                let left = lease.lease_seconds.saturating_sub(lease.renew_seconds);
                if left < 60 {
                    return lease;
                }
                lease.renew_seconds = left / 2;
                lease.lease_seconds = left;
            }
        }
    }
}

/// Starts the uplink's thread and returns where its state is kept.
pub(crate) fn start() -> Shared {
    let shared = Shared::default();
    shared.lock().unwrap_or_else(PoisonError::into_inner).began = Some(Instant::now());
    let state = Arc::clone(&shared);
    let spawned = std::thread::Builder::new()
        .name("uplink".into())
        .spawn(move || {
            if let Err(why) = run(&state) {
                log(&format!("the VM's network interface has no address: {why}"));
                state.lock().unwrap_or_else(PoisonError::into_inner).failed = Some(why.to_string());
            }
        });
    if let Err(why) = spawned {
        log(&format!("cannot start the uplink thread: {why}"));
    }
    shared
}
