//! `vmtest dial-soak`: many 1 GiB transfers over dialled connections, one after another, to find a stall.
//!
//! Every transfer is printed with the wall clock, its time and its rate; every tenth, the guest's memory. The
//! run stops at the first transfer that is short, fails, or is slower than a tenth of the median so far.
//!
//! ```text
//! DOZE_SOAK_N=200        how many transfers (default 200)
//! DOZE_SOAK_MB=2048      the guest's memory
//! DOZE_SOAK_MODE=plain   plain | stdio (a container printing all the while) | pair (a second transfer at the
//!                        same time) | both
//! DOZE_BOOT_TIMEOUT      the harness ends the VM after this many seconds (default 900): set it well above
//!                        the run's length
//! ```

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use doze_runspec::{ContainerRequest, NetworkMode};

use crate::net::Net;
use crate::{Image, Vm, shell};

/// A transfer that gives no byte for this long has stopped (`DOZE_SOAK_STALL`, seconds; 30 unless said).
fn stall() -> Duration {
    Duration::from_secs(env("DOZE_SOAK_STALL", 30) as u64)
}

/// Node's HTTP server: `/big/N` is N MiB written with back-pressure, anything else a line.
const SERVER: &str = "require('http').createServer((q, s) => { const m = /^\\/big\\/(\\d+)/.exec(q.url); if (m) { s.writeHead(200); const b = Buffer.alloc(1 << 20); let n = +m[1]; const more = () => { while (n-- > 0) { if (!s.write(b)) return s.once('drain', more); } s.end(); }; more(); } else s.end('hello\\n'); }).listen(80)";

/// What the guest says of its memory and its sockets, on one line.
const MEMORY: &str = "awk '/^(MemFree|MemAvailable|AnonPages|Slab|SUnreclaim|Buffers|Cached):/ {printf \"%s %s kB  \", $1, $2}' /proc/meminfo; echo; grep -E '^(sockets|TCP):' /proc/net/sockstat | tr '\\n' ' '; echo";

fn env(name: &str, default: usize) -> usize {
    std::env::var(name)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

/// The wall clock, UTC, to the millisecond.
fn clock() -> String {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    let day = now.as_secs() % 86_400;
    format!(
        "{:02}:{:02}:{:02}.{:03}Z",
        day / 3600,
        day % 3600 / 60,
        day % 60,
        now.subsec_millis()
    )
}

/// Reads one answer to its end: how many bytes came, how long it took, and the slowest whole second (in
/// bytes), which shows a stall inside a transfer that still ends.
/// What reading one answer came to: the bytes, the time, the slowest whole second (in bytes), and the
/// connection itself, still open, if it stopped giving bytes before its end.
type Drained = (usize, Duration, usize, Option<UnixStream>);

fn drain(mut conn: UnixStream) -> Drained {
    conn.set_read_timeout(Some(stall())).unwrap();
    let (began, mut total, mut buffer) = (Instant::now(), 0usize, vec![0u8; 1 << 20]);
    let (mut second, mut in_second, mut slowest) = (Instant::now(), 0usize, usize::MAX);
    loop {
        match conn.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => {
                total += read;
                in_second += read;
            }
            Err(e) => {
                println!(
                    "    {} no byte for {:?} after {total} bytes: {e}",
                    clock(),
                    stall()
                );
                return (total, began.elapsed(), slowest, Some(conn));
            }
        }
        if second.elapsed() >= Duration::from_secs(1) {
            slowest = slowest.min(in_second);
            (second, in_second) = (Instant::now(), 0);
        }
    }
    (total, began.elapsed(), slowest, None)
}

/// How many more bytes come within two seconds, and whether the end of the stream does.
fn more(conn: &mut UnixStream) -> (usize, bool) {
    // (macOS refuses the option on a socket whose end has been seen: then the read returns at once anyway.)
    let _ = conn.set_read_timeout(Some(Duration::from_secs(2)));
    let (mut total, mut buffer) = (0, vec![0u8; 1 << 16]);
    loop {
        match conn.read(&mut buffer) {
            Ok(0) => return (total, true),
            Ok(read) => total += read,
            Err(_) => return (total, false),
        }
    }
}

/// A transfer has stopped with its connection open: what is the state of things, and what moves it?
fn investigate(vm: &mut Vm, net: &mut Net, alpine: &Image, mut conn: UnixStream, got: usize) {
    println!(
        "    {} STALLED with {got} bytes read; the connection is held open",
        clock()
    );
    diagnose(vm);
    println!(
        "    {} waiting 2 s more: {:?} (bytes, end)",
        clock(),
        more(&mut conn)
    );
    // Other traffic over vsock (the control connection and a new stream connection), and the guest's sockets
    // as they are now: a dial in progress is one TCP socket more in the guest's own namespace.
    memory(vm, net, alpine, 9000);
    println!("    {} after other traffic: {:?}", clock(), more(&mut conn));
    let wrote = conn.write_all(b"\n");
    println!(
        "    {} after one byte written to the stalled connection ({wrote:?}): {:?}",
        clock(),
        more(&mut conn)
    );
    let shut = conn.shutdown(std::net::Shutdown::Write);
    println!(
        "    {} after its writing half was closed ({shut:?}): {:?}",
        clock(),
        more(&mut conn)
    );
    memory(vm, net, alpine, 9001);
}

fn begin(vm: &mut Vm, mebibytes: usize) -> Result<UnixStream, String> {
    let ticket = vm.ticket();
    let mut conn = vm.client.dial("web", 80, &ticket).map_err(|f| f.message)?;
    conn.write_all(format!("GET /big/{mebibytes} HTTP/1.0\r\n\r\n").as_bytes())
        .map_err(|e| e.to_string())?;
    Ok(conn)
}

fn memory(vm: &mut Vm, net: &mut Net, alpine: &Image, n: usize) {
    let name = format!("mem{n}");
    let (_, out, _) = net.run(vm, &name, alpine, &NetworkMode::Host, MEMORY);
    for line in out.lines() {
        println!("    {} guest: {line}", clock());
    }
}

/// Where the run's files go: `DOZE_SOAK_DIR`, or `target-guest/soak`.
fn directory() -> std::path::PathBuf {
    let dir = std::env::var_os("DOZE_SOAK_DIR")
        .map_or_else(|| crate::repo().join("target-guest/soak"), Into::into);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// What the Mac's side looks like at a stop: the harness's threads and descriptors, this process's, and the
/// Unix sockets' queues. Then whether the agent still takes a new stream connection.
fn diagnose(vm: &Vm) {
    let (dir, boot, me) = (directory(), vm.child.id(), std::process::id());
    let stamp = clock().replace(':', "");
    let script = format!(
        "sample {boot} 1 -file {d}/stall-{stamp}.boot.sample >/dev/null 2>&1; lsof -p {boot} > {d}/stall-{stamp}.boot.lsof 2>&1; lsof -p {me} > {d}/stall-{stamp}.vmtest.lsof 2>&1; sample {me} 1 -file {d}/stall-{stamp}.vmtest.sample >/dev/null 2>&1; netstat -n -f unix > {d}/stall-{stamp}.netstat 2>&1",
        d = dir.display()
    );
    let _ = std::process::Command::new("/bin/sh")
        .arg("-c")
        .arg(script)
        .status();
    println!(
        "    {} the Mac's side is in {}/stall-{stamp}.*",
        clock(),
        dir.display()
    );
    let began = Instant::now();
    let probe = UnixStream::connect(vm.sockets.join("streams.sock")).and_then(|mut conn| {
        conn.set_read_timeout(Some(Duration::from_secs(10)))?;
        conn.write_all(
            b"{\"proto\":2,\"peer\":\"engine\",\"version\":\"\",\"stream\":\"nosuch\"}\n",
        )?;
        let mut answer = [0u8; 200];
        let read = conn.read(&mut answer)?;
        Ok(String::from_utf8_lossy(&answer[..read]).into_owned())
    });
    println!(
        "    {} a new stream connection with an unknown ticket, after {:?}: {probe:?}",
        clock(),
        began.elapsed()
    );
}

fn rate(bytes: usize, took: Duration) -> f64 {
    bytes as f64 / 1e6 / took.as_secs_f64()
}

pub(crate) fn run(images: &[Image]) {
    let [alpine, node, _] = images else { panic!() };
    let (count, megabytes) = (env("DOZE_SOAK_N", 200), env("DOZE_SOAK_MB", 2048));
    let size = env("DOZE_SOAK_MIB", 1024);
    let (whole, every) = (size << 20, env("DOZE_SOAK_MEM_EVERY", 10));
    let mode = std::env::var("DOZE_SOAK_MODE").unwrap_or_else(|_| "plain".to_owned());
    let (chatter, pair) = (
        matches!(mode.as_str(), "stdio" | "both"),
        matches!(mode.as_str(), "pair" | "both"),
    );
    let load = std::process::Command::new("uptime").output().unwrap();
    println!(
        "{} dial-soak: {count} transfers of {size} MiB, guest {megabytes} MB, mode {mode}; the Mac: {}",
        clock(),
        String::from_utf8_lossy(&load.stdout).trim()
    );
    let mut vm = Vm::boot(&[alpine, node], u32::try_from(megabytes).unwrap());
    let mut net = Net::new(&mut vm);
    net.network(&mut vm, "soak", |_| {});
    let on_soak = NetworkMode::Named("soak".to_owned());
    let web = ContainerRequest {
        network_mode: on_soak,
        entrypoint: Some(vec!["node".into(), "-e".into(), SERVER.into()]),
        command: Some(vec![]),
        ..ContainerRequest::default()
    };
    let web = net.start(&mut vm, "web", node, &web);
    let mut ready = crate::netnames::fetch(&mut vm, "web", 80);
    for _ in 0..200 {
        if ready.is_ok() {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
        ready = crate::netnames::fetch(&mut vm, "web", 80);
    }
    // About 100 kB a second of standard output, on its own stream connection, for as long as the run lasts.
    let talker = chatter.then(|| {
        let line = "x".repeat(1000);
        let script = format!("while :; do echo {line}; usleep 10000; done");
        vm.prepare("talker", alpine);
        let spec = vm.spec("talker", alpine, &shell(&script));
        vm.start("talker", spec).unwrap()
    });
    let mut rates: Vec<f64> = Vec::new();
    let mut stopped = None;
    for n in 0..count {
        if n % every == 0 {
            memory(&mut vm, &mut net, alpine, n);
        }
        let at = clock();
        let other =
            pair.then(|| begin(&mut vm, size).map(|conn| std::thread::spawn(|| drain(conn))));
        let (bytes, took, slowest, held) = match begin(&mut vm, size) {
            Ok(conn) => drain(conn),
            Err(message) => {
                stopped = Some(format!("transfer {n}: the dial failed: {message}"));
                break;
            }
        };
        let mut line = format!(
            "{at} transfer {n:3}: {} MiB in {:.2} s, {:.0} MB/s",
            bytes >> 20,
            took.as_secs_f64(),
            rate(bytes, took)
        );
        if slowest != usize::MAX {
            line.push_str(&format!(", slowest second {} MiB", slowest >> 20));
        }
        let mut short = bytes < whole;
        match other {
            Some(Ok(thread)) => {
                let (bytes, took, _, _) = thread.join().unwrap();
                line.push_str(&format!(
                    "; the second at once: {} MiB, {:.0} MB/s",
                    bytes >> 20,
                    rate(bytes, took)
                ));
                short |= bytes < whole;
            }
            Some(Err(message)) => {
                stopped = Some(format!("transfer {n}: the second dial failed: {message}"));
            }
            None => {}
        }
        if let Some(talker) = &talker {
            let printed = vm.client.output.get_mut(&talker.0).map(|o| {
                o.stdout.clear();
                o.received
            });
            line.push_str(&format!("; the talker has printed {printed:?} bytes"));
        }
        println!("{line}");
        if let Some(conn) = held {
            investigate(&mut vm, &mut net, alpine, conn, bytes);
            stopped = Some(format!(
                "transfer {n} stalled {} bytes before its end",
                (whole + 102).saturating_sub(bytes)
            ));
            break;
        }
        let mut sorted = rates.clone();
        sorted.sort_by(f64::total_cmp);
        let median = sorted.get(sorted.len() / 2).copied();
        let now = rate(bytes, took);
        if short {
            stopped = Some(format!("transfer {n} was short"));
        } else if let Some(median) = median.filter(|m| rates.len() >= 5 && now < m / 10.0) {
            stopped = Some(format!(
                "transfer {n} ran at {now:.0} MB/s, under a tenth of the median {median:.0} MB/s"
            ));
        }
        if stopped.is_some() {
            break;
        }
        rates.push(now);
    }
    rates.sort_by(f64::total_cmp);
    if let (Some(low), Some(mid), Some(high)) =
        (rates.first(), rates.get(rates.len() / 2), rates.last())
    {
        println!(
            "{} {} whole transfers: slowest {low:.0}, median {mid:.0}, fastest {high:.0} MB/s",
            clock(),
            rates.len()
        );
    }
    if let Some(why) = &stopped {
        println!("{} STOPPED: {why}", clock());
        // What the guest looks like right now, if it still answers.
        let alive = vm.call(doze_containers_proto::guest::Op::Stats);
        println!("    the agent answers `stats`: {:?}", alive.is_ok());
        if alive.is_ok() {
            memory(&mut vm, &mut net, alpine, count + 1);
        }
        if std::env::var_os("DOZE_SOAK_HOLD").is_some() {
            println!("    holding the VM as it is (DOZE_SOAK_HOLD); kill this process to end it");
            std::thread::sleep(Duration::from_secs(3600));
        }
        std::process::exit(1);
    }
    memory(&mut vm, &mut net, alpine, count);
    // The kernel lets go of closed vsock connections' buffers within its 8 s timer.
    std::thread::sleep(Duration::from_secs(10));
    memory(&mut vm, &mut net, alpine, count + 1);
    if let Some(talker) = &talker {
        crate::scenarios::signal(&mut vm, "talker", 9, true);
        let _ = vm.client.wait_exit(talker);
        vm.release("talker");
    }
    net.stop(&mut vm, "web", &web);
    vm.shutdown();
    println!("{} done: no stall", clock());
}
