use doze_containers_proto::guest::{Answer, ContainerStats, Op};
use doze_containers_proto::{ErrorCode, StreamTicket};
use doze_runspec::ContainerRequest;

use crate::{Image, Vm, command, images, shell};

pub(crate) struct Tally {
    passed: u32,
    failed: Vec<String>,
}

impl Tally {
    pub(crate) fn new() -> Self {
        Self {
            passed: 0,
            failed: Vec::new(),
        }
    }

    /// Says how it went, and fails the run if anything did.
    pub(crate) fn finish(&self) {
        println!(
            "{} passed, {} failed {:?}",
            self.passed,
            self.failed.len(),
            self.failed
        );
        assert!(self.failed.is_empty());
    }

    pub(crate) fn check(&mut self, name: &str, ok: bool, detail: impl std::fmt::Debug) {
        if ok {
            self.passed += 1;
            println!("  ok    {name}");
        } else {
            println!("  FAIL  {name}: {detail:?}");
            self.failed.push(name.to_owned());
        }
    }
}

pub(crate) fn stats(vm: &mut Vm, container: &str) -> ContainerStats {
    let Ok(Answer::Stats(all)) = vm.call(Op::Stats) else {
        panic!("stats")
    };
    all.into_iter()
        .find(|s| s.container == container)
        .unwrap_or_else(|| panic!("no stats for {container}"))
}

pub(crate) fn signal(vm: &mut Vm, container: &str, signal: i32, all: bool) {
    vm.call(Op::Signal {
        container: container.to_owned(),
        signal,
        all,
    })
    .unwrap();
}

pub(crate) fn start(
    vm: &mut Vm,
    container: &str,
    image: &Image,
    request: &ContainerRequest,
) -> StreamTicket {
    vm.prepare(container, image);
    let spec = vm.spec(container, image, request);
    vm.start(container, spec)
        .unwrap_or_else(|fault| panic!("start {container}: {}", fault.message))
}

fn alpine(vm: &mut Vm, image: &Image, t: &mut Tally) {
    println!("alpine:3.20");
    let (exit, out, _) = vm.run(
        "a-release",
        image,
        &command(&["cat", "/etc/alpine-release"]),
    );
    t.check(
        "the image's file, exit 0",
        exit.code == 0 && out == "3.20.10\n",
        (&exit, &out),
    );
    let script = "echo pid=$$; hostname; id -u; grep -E 'CapEff|CapBnd|NoNewPrivs' /proc/self/status; ls /proc | grep -c '^[0-9]'; cat /etc/hostname; grep -c localhost /etc/hosts; ip -o link | wc -l; echo x 2>&1 > /proc/sys/kernel/domainname; wc -c < /proc/interrupts; ls /sys/firmware | wc -l";
    let (exit, out, err) = vm.run(
        "a-inside",
        image,
        &ContainerRequest {
            hostname: Some("box".into()),
            ..shell(script)
        },
    );
    let lines: Vec<&str> = out.lines().collect();
    t.check(
        "it is process 1 and sees only itself",
        lines.first() == Some(&"pid=1") && lines.get(6) == Some(&"3"),
        &out,
    );
    t.check(
        "host name, /etc/hostname, /etc/hosts",
        lines.get(1) == Some(&"box") && lines.get(7) == Some(&"box") && lines.get(8) == Some(&"1"),
        &out,
    );
    t.check(
        "Docker's default capabilities",
        out.contains("CapEff:\t00000000a80425fb") && out.contains("CapBnd:\t00000000a80425fb"),
        &out,
    );
    t.check("loopback only", lines.get(9) == Some(&"1"), &out);
    t.check(
        "/proc/sys is read-only; /proc/interrupts and /sys/firmware are masked",
        (out.clone() + &err).contains("Read-only file system") && out.ends_with("\n0\n0\n"),
        (&out, &err),
    );
    t.check("exit 0", exit.code == 0, exit);
    let (exit, _, _) = vm.run("a-exit7", image, &shell("exit 7"));
    t.check(
        "an exit code is reported",
        exit.code == 7 && !exit.oom,
        exit,
    );
    let (exit, out, _) = vm.run(
        "a-user",
        image,
        &ContainerRequest {
            user: Some("nobody".into()),
            ..shell("id -u; id -g; grep CapEff /proc/self/status; echo $HOME")
        },
    );
    t.check(
        "a user from the image's /etc/passwd",
        exit.code == 0 && out == "65534\n65534\nCapEff:\t0000000000000000\n/\n",
        &out,
    );
}

fn failures(vm: &mut Vm, image: &Image, t: &mut Tally) {
    // A default container may make device nodes (CAP_MKNOD), and the console is one; it must not open.
    let consoles = "mknod /dev/c0 c 229 0; (echo x > /dev/c0) 2>&1; true";
    let (_, out, _) = vm.run("a-console", image, &shell(consoles));
    t.check(
        "a container cannot open the console, even with a device node for it",
        out.contains("Operation not permitted"),
        &out,
    );
    vm.prepare("a-missing", image);
    let spec = vm.spec("a-missing", image, &command(&["nosuch"]));
    let fault = vm.start("a-missing", spec).unwrap_err();
    t.check("a missing program is Docker's 127", fault.message == "unable to start container process: exec: \"nosuch\": executable file not found in $PATH" && fault.exit_code == Some(127), &fault);
    let spec = vm.spec("a-missing", image, &command(&["/etc/passwd"]));
    let fault = vm.start("a-missing", spec).unwrap_err();
    t.check(
        "a file that cannot run is Docker's 126",
        fault
            .message
            .ends_with("exec: \"/etc/passwd\": permission denied")
            && fault.exit_code == Some(126),
        &fault,
    );
    let spec = vm.spec("a-missing", image, &shell("echo after the failures"));
    let stdio = vm.start("a-missing", spec).unwrap();
    let exit = vm.client.wait_exit(&stdio).unwrap();
    t.check(
        "the same container starts after failed starts",
        exit.code == 0 && vm.client.stdout(&stdio) == "after the failures\n",
        exit,
    );
    vm.release("a-missing");
}

fn streams(vm: &mut Vm, image: &Image, t: &mut Tally) {
    println!("standard streams");
    let stdio = start(
        vm,
        "s-cat",
        image,
        &ContainerRequest {
            open_stdin: true,
            ..command(&["cat"])
        },
    );
    vm.client
        .input(&stdio, b"hello through the console\n")
        .unwrap();
    vm.client.close_input(&stdio).unwrap();
    let exit = vm.client.wait_exit(&stdio).unwrap();
    t.check(
        "standard input reaches the process and its end does too",
        exit.code == 0 && vm.client.stdout(&stdio) == "hello through the console\n",
        vm.client.stdout(&stdio),
    );
    vm.release("s-cat");
    let (exit, out, err) = vm.run(
        "s-both",
        image,
        &shell("echo to-out; echo to-err >&2; head -c 300000 /dev/zero | tr '\\0' x"),
    );
    t.check(
        "stdout and stderr stay apart; 300 kB arrives whole",
        exit.code == 0 && err == "to-err\n" && out.len() == 7 + 300_000 && out.ends_with("xxx"),
        (out.len(), &err),
    );
    let request = ContainerRequest {
        tty: true,
        open_stdin: true,
        ..shell("tty; read x; stty size")
    };
    let stdio = start(vm, "s-tty", image, &request);
    if let Err(fault) = vm
        .client
        .wait_output(&stdio, |o| o.stdout.windows(4).any(|w| w == b"/dev"))
    {
        panic!(
            "{}: {:?} {:?} {:?}",
            fault.message,
            vm.client.stdout(&stdio),
            vm.client.stderr(&stdio),
            vm.client.exits
        );
    }
    vm.call(Op::Resize {
        stdio: stdio.clone(),
        cols: 100,
        rows: 40,
    })
    .unwrap();
    vm.client.input(&stdio, b"\n").unwrap();
    let exit = vm.client.wait_exit(&stdio).unwrap();
    let out = vm.client.stdout(&stdio);
    t.check(
        "a terminal, resized",
        exit.code == 0 && out.contains("/dev/pts/0") && out.contains("40 100"),
        &out,
    );
    vm.release("s-tty");
}

/// A small VM, and a container with no limit that takes all its memory: the agent says the guest is short of
/// memory before the kernel kills the container.
fn pressure(image: &Image) {
    println!("memory pressure in a 256 MB guest");
    let mut vm = Vm::boot(&[image], 256);
    let mut t = Tally {
        passed: 0,
        failed: Vec::new(),
    };
    // Fill the page cache from the image's files, then take all the memory there is: the kernel has to reclaim
    // (which stalls tasks, which is what pressure measures) before it gives up and kills.
    let hog = "find /usr -type f -exec cat {} + > /dev/null 2>&1; tail /dev/zero";
    let request = ContainerRequest {
        entrypoint: Some(vec![String::new()]),
        ..shell(hog)
    };
    let (exit, _, _) = vm.run("p-hog", image, &request);
    println!(
        "    pressure events: {:?}; the hog: {exit:?}",
        vm.client.pressure
    );
    let some = vm.client.pressure.iter().any(|level| level == "some");
    t.check(
        "the guest reported memory pressure",
        some,
        &vm.client.pressure,
    );
    t.check(
        "the kernel killed the container, not the agent: 137, oom",
        exit.code == 137 && exit.oom,
        exit,
    );
    let after = ContainerRequest {
        entrypoint: Some(vec![String::new()]),
        ..shell("echo still here")
    };
    let (exit, out, _) = vm.run("p-after", image, &after);
    t.check(
        "the agent goes on",
        exit.code == 0 && out == "still here\n",
        &out,
    );
    vm.shutdown();
    assert!(t.failed.is_empty(), "{:?}", t.failed);
}

pub(crate) fn run(name: &str) {
    let all = images();
    let [alpine_image, node_image, postgres_image] = all.as_slice() else {
        panic!()
    };
    if name == "clean-stop" {
        return crate::volumes::clean_stop(&all);
    }
    if name == "cuts" {
        return crate::cuts::random_cuts(&all);
    }
    if name == "disk-bench" {
        return crate::cuts::disk_bench(&all);
    }
    if name == "net-bench" {
        crate::with_network();
        return crate::netbench::run(&all);
    }
    if name == "dial-soak" {
        return crate::dialsoak::run(&all);
    }
    if name == "net-udp" {
        crate::with_network();
        return crate::netudp::run(&all);
    }
    if name == "spoof-probe" {
        crate::with_network();
        return crate::netsec::spoof_probe(&all);
    }
    if name == "tty" {
        return crate::ttyexec::run(&all);
    }
    if name == "nested" {
        return crate::agentasks::nested(&all);
    }
    if name == "layer-relookup" {
        return crate::agentasks::layer_relookup(&all);
    }
    if name == "dial-port" {
        return crate::dialport::run(&all);
    }
    if name == "stream-sessions" {
        return crate::streamsession::run(&all);
    }
    if name == "dial-wait" {
        return crate::agentasks::dial_wait(&all);
    }
    if name == "quick-exit" {
        return crate::agentasks::quick_exit(&all);
    }
    if name == "disk-trim" {
        return crate::agentasks::disk_trim(&all);
    }
    if name == "order" {
        return crate::lifecycle::order(&all);
    }
    if name == "net" {
        crate::with_network();
        return crate::net::run(&all);
    }
    if name.starts_with("binds") {
        return crate::binds::run(name);
    }
    if name == "volumes" {
        return crate::volumes::run(&all);
    }
    if name == "engine-ops" {
        return crate::engineops::run(&all);
    }
    if name == "disk-full" {
        return crate::diskfull::run(&all);
    }
    if name == "pressure" {
        return pressure(node_image);
    }
    if name == "rosetta" {
        return crate::rosetta::run(&all);
    }
    if name == "rosetta-without" {
        return crate::rosetta::without();
    }
    if name == "rosetta-bench" {
        return crate::rosettabench::bench(&all);
    }
    if name == "rosetta-runtimes" {
        return crate::rosettabench::runtimes(&all);
    }
    // As the engine will run it: with a data disk, so writable layers are on ext4. DOZE_NO_DATA=1 leaves it
    // out, and the same scenarios run with writable layers in memory.
    let disk = std::env::var_os("DOZE_NO_DATA")
        .is_none()
        .then(|| crate::volumes::data_disk("all", "64G"));
    let disks: Vec<String> = disk.iter().map(|(_, argument)| argument.clone()).collect();
    let mut vm = Vm::boot_with(&all.iter().collect::<Vec<_>>(), 1024, &disks);
    println!(
        "ready {:?} after VM start, 19 layer disks attached",
        vm.ready_after()
    );
    println!("{:?}", vm.capabilities);
    let mut t = Tally {
        passed: 0,
        failed: Vec::new(),
    };
    if name == "sh" {
        // `vmtest sh` with DOZE_SH='script': runs it in an alpine container and prints what came out.
        let script = std::env::var("DOZE_SH").expect("DOZE_SH");
        let image = match std::env::var("DOZE_IMAGE").as_deref() {
            Ok("node") => node_image,
            Ok("postgres") => postgres_image,
            _ => alpine_image,
        };
        let privileged = std::env::var_os("DOZE_PRIVILEGED").is_some();
        let request = doze_runspec::ContainerRequest {
            privileged,
            ..shell(&script)
        };
        let (exit, out, err) = vm.run("sh", image, &request);
        println!("{exit:?}\n--- stdout\n{out}--- stderr\n{err}");
    }
    let wanted = |part: &str| name == "all" || name == part;
    if wanted("alpine") {
        alpine(&mut vm, alpine_image, &mut t);
        failures(&mut vm, alpine_image, &mut t);
    }
    if wanted("streams") {
        streams(&mut vm, alpine_image, &mut t);
    }
    if wanted("lifecycle") {
        crate::lifecycle::lifecycle(&mut vm, alpine_image, &mut t);
    }
    if wanted("boundary") {
        crate::boundary::boundary(&mut vm, node_image, &mut t);
    }
    if wanted("transport") {
        crate::transport::transport(&mut vm, alpine_image, &mut t);
    }
    if wanted("node") {
        crate::servers::node(&mut vm, node_image, &mut t);
    }
    if wanted("postgres") {
        crate::servers::postgres(&mut vm, postgres_image, &mut t);
    }
    let left = vm.call(Op::Stats).unwrap();
    t.check(
        "nothing is left running",
        left == Answer::Stats(Vec::new()),
        left,
    );
    let fault = vm
        .call(Op::Release {
            container: "never".into(),
            volumes: Vec::new(),
        })
        .unwrap_err();
    t.check(
        "an unknown container is not-found",
        fault.code == ErrorCode::NotFound,
        fault,
    );
    vm.shutdown();
    println!("the VM powered off on shutdown");
    if let Some((image, _)) = &disk {
        let (clean, summary) = crate::volumes::fsck(image);
        t.check("the data disk is left clean (e2fsck -fn)", clean, &summary);
        let _ = std::fs::remove_file(image);
    }
    println!(
        "{} passed, {} failed {:?}",
        t.passed + 1,
        t.failed.len(),
        t.failed
    );
    assert!(t.failed.is_empty());
}
