use doze_containers_proto::guest::{Answer, ContainerStats, Op};
use doze_containers_proto::{ErrorCode, StreamTicket};
use doze_runspec::ContainerRequest;

use crate::{Image, Vm, images, shell};

mod basics;

use basics::{alpine, failures, streams};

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
