//! What the engine's author asked of the agent, in the VM: a `dial` that waits for its port, the end of a
//! process that ends at once, and the data disk without `discard`. None of these VMs has a network device.

use std::time::{Duration, Instant};

use doze_containers_proto::guest::{Answer, Op};
use doze_runspec::{ContainerRequest, NetworkMode};

use crate::net::{HTTP_SERVER, Net};
use crate::scenarios::Tally;
use crate::{Image, Vm, shell};

/// VM starts are kept at least this far apart (the rule on this Mac while its network is watched).
const BETWEEN_STARTS: Duration = Duration::from_secs(10);

fn pause_before_start(last: &mut Option<Instant>) {
    if let Some(at) = last {
        std::thread::sleep(BETWEEN_STARTS.saturating_sub(at.elapsed()));
    }
    *last = Some(Instant::now());
}

/// `vmtest dial-wait`.
pub(crate) fn dial_wait(images: &[Image]) {
    let [alpine, ..] = images else { panic!() };
    let mut vm = Vm::boot(&[alpine], 1024);
    let mut t = Tally::new();
    let mut net = Net::new(&mut vm);
    net.network(&mut vm, "w", |_| {});
    let late = ContainerRequest {
        network_mode: NetworkMode::Named("w".into()),
        ..shell(&format!("sleep 1.5; {HTTP_SERVER}"))
    };
    // A dial at once to a server that listens 1.5 s after its start: without a wait it is refused...
    let early = net.start(&mut vm, "late1", alpine, &late);
    let ticket = vm.ticket();
    let refused = vm.client.dial("late1", 80, &ticket).map(|_| ());
    t.check(
        "a dial without a wait, before the port listens, is refused",
        refused
            .as_ref()
            .is_err_and(|f| f.message.contains("refused")),
        &refused,
    );
    net.stop(&mut vm, "late1", &early);
    // ... and with one, it connects as soon as the port listens, and the request is answered.
    let server = net.start(&mut vm, "late2", alpine, &late);
    let began = Instant::now();
    let ticket = vm.ticket();
    let conn = vm.client.dial_within("late2", 80, &ticket, 5000);
    let connected = began.elapsed();
    let answer = conn.and_then(|mut conn| {
        use std::io::{Read, Write};
        conn.write_all(b"GET / HTTP/1.0\r\n\r\n").map_err(|e| {
            doze_containers_proto::Fault::new(doze_containers_proto::ErrorCode::Host, e.to_string())
        })?;
        let _ = conn.shutdown(std::net::Shutdown::Write);
        let mut text = String::new();
        let _ = conn.read_to_string(&mut text);
        Ok(text)
    });
    println!(
        "    connected {connected:?} after the dial, the server listening about 1.5 s after its start"
    );
    t.check(
        "a dial with a wait of 5 s connects once the port listens, and is answered",
        answer.as_ref().is_ok_and(|a| a.contains("hello from web"))
            && connected >= Duration::from_millis(900)
            && connected < Duration::from_secs(4),
        (&answer, connected),
    );
    // A port that never listens: the answer comes after the wait, with what was tried.
    let ticket = vm.ticket();
    let began = Instant::now();
    let never = vm.client.dial_within("late2", 81, &ticket, 400).map(|_| ());
    let waited = began.elapsed();
    println!("    a port nobody listens on, a wait of 400 ms: {waited:?}: {never:?}");
    t.check(
        "a port that never listens is refused after the wait, saying how often it was tried",
        never.as_ref().is_err_and(|f| f.message.contains("tried"))
            && waited >= Duration::from_millis(350)
            && waited < Duration::from_secs(3),
        (&never, waited),
    );
    // The agent answers other requests while a dial waits (it does not hold its lock for the wait).
    let ticket = vm.ticket();
    let op = Op::Dial {
        container: "late2".into(),
        port: 82,
        address: None,
        stdio: ticket,
        protocol: None,
        wait_ms: 3000,
    };
    let began = Instant::now();
    let answered = vm.call(op).is_ok();
    let list = vm.call(Op::List);
    t.check(
        "a waiting dial is answered at once and the agent goes on answering",
        answered && list.is_ok() && began.elapsed() < Duration::from_secs(1),
        began.elapsed(),
    );
    net.stop(&mut vm, "late2", &server);
    vm.shutdown();
    t.finish();
}

fn run_true(vm: &mut Vm, alpine: &Image, name: &str) -> i32 {
    vm.prepare(name, alpine);
    let spec = vm.spec(name, alpine, &shell("true"));
    let stdio = vm.start(name, spec).unwrap();
    let exit = vm
        .client
        .wait_exit(&stdio)
        .unwrap_or_else(|f| panic!("{name}: {}", f.message));
    vm.release(name);
    exit.code
}

fn in_order(vm: &Vm) -> (usize, usize, bool) {
    let (mut started, mut exited, mut ordered) = (0, 0, true);
    for arrival in &vm.client.arrivals {
        if arrival.ends_with(" started") {
            started += 1;
        } else if arrival.starts_with("exited ") {
            exited += 1;
            ordered &= exited <= started;
        }
    }
    (started, exited, ordered)
}

/// `vmtest quick-exit`: `true`, the first thing after a fresh boot, five boots; then 200 times in one VM.
pub(crate) fn quick_exit(images: &[Image]) {
    let [alpine, ..] = images else { panic!() };
    let mut t = Tally::new();
    let mut last = None;
    for boot in 0..5 {
        pause_before_start(&mut last);
        let mut vm = Vm::boot(&[alpine], 512);
        let code = run_true(&mut vm, alpine, "first");
        let (started, exited, ordered) = in_order(&vm);
        t.check(
            &format!(
                "boot {boot}: `true` as the first container ends, and its end follows its start"
            ),
            code == 0 && (started, exited) == (1, 1) && ordered,
            (started, exited),
        );
        vm.shutdown();
    }
    pause_before_start(&mut last);
    let mut vm = Vm::boot(&[alpine], 512);
    let codes: Vec<i32> = (0..200)
        .map(|n| run_true(&mut vm, alpine, &format!("q{n}")))
        .collect();
    let (started, exited, ordered) = in_order(&vm);
    t.check(
        "200 containers running `true`: every end reported, none before the answer to its start",
        codes.iter().all(|c| *c == 0) && (started, exited) == (200, 200) && ordered,
        (started, exited),
    );
    vm.shutdown();
    t.finish();
}

/// One mode of mounting the data disk, and what it costs: small files made and removed on a volume and on
/// the writable layer, three runs each, timed by node's monotonic clock in the container, each step ending in a
/// `sync` (so that the disk's work, the TRIMs of `discard` above all, is inside the time).
fn small_files(vm: &mut Vm, node: &Image, mode: &str) -> Vec<String> {
    let script = r#"
const fs = require('fs'), { execSync } = require('child_process');
const now = () => Number(process.hrtime.bigint()) / 1e9;
for (const where of ['/v', '/layer']) {
  fs.mkdirSync(where, { recursive: true });
  for (const n of [1000, 5000]) {
    for (let run = 1; run <= 3; run++) {
      const d = `${where}/d`;
      fs.mkdirSync(d);
      let a = now();
      for (let i = 0; i < n; i++) fs.writeFileSync(`${d}/f${i}`, 'x\n');
      execSync('sync');
      let b = now();
      fs.rmSync(d, { recursive: true });
      execSync('sync');
      let c = now();
      console.log(`${where} ${n} ${run} ${(b - a).toFixed(3)} ${(c - b).toFixed(3)}`);
    }
  }
}"#;
    let mode_name = mode.replace([' ', '+'], "-");
    let mount = doze_runspec::Mount::Volume {
        name: Some(format!("bench-{mode_name}")),
        target: "/v".into(),
        read_only: false,
        nocopy: true,
        subpath: None,
    };
    let request = ContainerRequest {
        mounts: vec![mount],
        entrypoint: Some(vec!["node".into(), "-e".into(), script.into()]),
        command: Some(vec![]),
        ..ContainerRequest::default()
    };
    let (exit, out, err) = vm.run(&format!("small-{mode_name}"), node, &request);
    assert_eq!(exit.code, 0, "{err}");
    out.lines()
        .map(|line| {
            let w: Vec<&str> = line.split_whitespace().collect();
            let at = |i: usize| w.get(i).copied().unwrap_or("?");
            format!(
                "{mode:<16} {:<6} {:>5} files, run {}: write {} s, delete {} s",
                at(0),
                at(1),
                at(2),
                at(3),
                at(4)
            )
        })
        .collect()
}

fn allocated_kb(image: &std::path::Path) -> u64 {
    let out = std::process::Command::new("du")
        .arg("-k")
        .arg(image)
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout)
        .split_whitespace()
        .next()
        .unwrap_or("0")
        .parse()
        .unwrap_or(0)
}

/// `vmtest disk-trim`: the data disk with and without `discard` (and `noatime`), and a gigabyte given back by
/// `trim`, measured on the Mac with `du`.
pub(crate) fn disk_trim(images: &[Image]) {
    let [alpine, node, _] = images else { panic!() };
    let mut last = None;
    let mut t = Tally::new();
    let load = std::process::Command::new("uptime")
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default();
    println!("the Mac at the start: {}", load.trim());
    for (mode, cmdline) in [
        ("no discard", ""),
        ("discard", "doze.disk=discard"),
        ("noatime", "doze.disk=noatime"),
        ("discard+noatime", "doze.disk=discard,noatime"),
    ] {
        let disk =
            crate::volumes::data_disk(&format!("trim-{}", mode.replace([' ', '+'], "-")), "16G");
        pause_before_start(&mut last);
        harness_env("DOZE_CMDLINE", cmdline);
        let mut vm = Vm::boot_with(&[alpine, node], 1024, std::slice::from_ref(&disk.1));
        for line in small_files(&mut vm, node, mode) {
            println!("    {line}");
        }
        if mode == "no discard" || mode == "discard" {
            let before = allocated_kb(&disk.0);
            let (_, _, err) = vm.run(&format!("gig-{}", mode.len()), alpine, &shell("dd if=/dev/urandom of=/layer-big bs=1M count=1024 2>/dev/null; sync; rm /layer-big; sync"));
            std::thread::sleep(Duration::from_millis(500));
            let deleted = allocated_kb(&disk.0);
            let trimmed = vm.call(Op::Trim);
            std::thread::sleep(Duration::from_millis(500));
            let after = allocated_kb(&disk.0);
            println!(
                "    {mode}: the image on the Mac {before} kB before, {deleted} kB after 1 GiB written and deleted, {after} kB after `trim` ({trimmed:?}) {err}"
            );
            if mode == "no discard" {
                t.check("without discard, a deleted gigabyte stays on the Mac until `trim`, and `trim` gives it back", deleted > before + 900_000 && after < before + 100_000 && matches!(trimmed, Ok(Answer::Trimmed { .. })), (before, deleted, after));
            }
        }
        vm.shutdown();
        let _ = std::fs::remove_file(&disk.0);
    }
    harness_env("DOZE_CMDLINE", "");
    let load = std::process::Command::new("uptime")
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default();
    println!("the Mac at the end: {}", load.trim());
    t.finish();
}

/// Sets a variable for the harnesses this process starts from now on.
fn harness_env(name: &str, value: &str) {
    let mut env = crate::HARNESS_ENV.lock().unwrap();
    env.retain(|(n, _)| n != name);
    env.push((name.to_owned(), value.to_owned()));
}

/// `vmtest nested`: a privileged container moves itself into a cgroup of its own and turns controllers on for
/// its children (BuildKit's entrypoint does); an `exec` then still runs, in that cgroup.
pub(crate) fn nested(images: &[Image]) {
    let [alpine, ..] = images else { panic!() };
    let mut vm = Vm::boot(&[alpine], 512);
    let mut t = Tally::new();
    let request = ContainerRequest {
        privileged: true,
        ..shell(
            "mkdir -p /sys/fs/cgroup/init && echo $$ > /sys/fs/cgroup/init/cgroup.procs && echo +pids > /sys/fs/cgroup/cgroup.subtree_control && echo nested; exec sleep 1000",
        )
    };
    vm.prepare("nest", alpine);
    let spec = vm.spec("nest", alpine, &request);
    let main = vm.start("nest", spec).unwrap();
    vm.client
        .wait_output(&main, |o| o.stdout.ends_with(b"nested\n"))
        .unwrap();
    let spec = vm.spec(
        "nest",
        alpine,
        &shell("echo exec-ok; cat /proc/self/cgroup"),
    );
    let exec = vm.exec("nest", spec);
    let out = exec.as_ref().ok().map(|stdio| {
        let _ = vm.client.wait_exit(stdio);
        vm.client.stdout(stdio)
    });
    t.check(
        "an exec into a container that nested its cgroup runs, in the first process's cgroup",
        out.as_deref() == Some("exec-ok\n0::/init\n"),
        (&out, exec.err().map(|f| f.message)),
    );
    let top = vm.call(Op::Top {
        container: "nest".into(),
    });
    t.check(
        "`top` still sees its process",
        matches!(&top, Ok(Answer::Processes(all)) if all.len() == 1),
        &top,
    );
    crate::scenarios::signal(&mut vm, "nest", 9, true);
    let _ = vm.client.wait_exit(&main);
    vm.release("nest");
    vm.shutdown();
    t.finish();
}

/// `vmtest layer-relookup` (with `DOZE_SHARE_LAYERS=1`): a layer file the host takes away and puts back under
/// the same name within a moment. The guest's virtio-fs remembers "no such file" for the name for a while;
/// with the agent's second look (a listing of the directory) the layer is found at once.
pub(crate) fn layer_relookup(images: &[Image]) {
    assert!(crate::shared_layers(), "run with DOZE_SHARE_LAYERS=1");
    let [alpine, ..] = images else { panic!() };
    let mut t = Tally::new();
    let mut last = None;
    for (mode, cmdline) in [
        ("without the second look", "doze.layers=no-relookup"),
        ("with it", ""),
    ] {
        harness_env("DOZE_CMDLINE", cmdline);
        pause_before_start(&mut last);
        let mut vm = Vm::boot(&[alpine], 512);
        // Once with the layer in use (a container holds its file open), once with none.
        vm.prepare("first", alpine);
        vm.release("first");
        // The top layer is removed on the host, the guest is asked for it (and remembers the miss), and a new
        // file comes under the same name, as the engine does when it converts a layer again.
        let (_, top) = alpine.layers.last().unwrap();
        let aside = top.with_extension("aside");
        std::fs::copy(top, &aside).unwrap();
        std::fs::remove_file(top).unwrap();
        let missed = vm.call(Op::Prepare {
            container: "miss".into(),
            layers: crate::layers_of(alpine),
            read_only: false,
        });
        std::fs::copy(&aside, top).unwrap();
        std::fs::remove_file(&aside).unwrap();
        let began = Instant::now();
        let mut found = None;
        while began.elapsed() < Duration::from_secs(10) {
            match vm.call(Op::Prepare {
                container: "again".into(),
                layers: crate::layers_of(alpine),
                read_only: false,
            }) {
                Ok(_) => {
                    found = Some(began.elapsed());
                    break;
                }
                Err(fault) if began.elapsed() < Duration::from_millis(30) => {
                    println!("      first try after it came back: {}", fault.message)
                }
                Err(_) => {}
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        println!(
            "    {mode}: missed while away: {:?}; found again {found:?} after it was put back",
            missed.as_ref().err().map(|f| &f.message)
        );
        if cmdline.is_empty() {
            t.check(
                "with the second look, a layer put back is found at once",
                missed.is_err() && found.is_some_and(|d| d < Duration::from_millis(100)),
                found,
            );
        }
        vm.shutdown();
    }
    harness_env("DOZE_CMDLINE", "");
    t.finish();
}
