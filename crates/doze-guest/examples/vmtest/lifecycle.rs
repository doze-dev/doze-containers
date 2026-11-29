//! One long-running container through freeze, thaw and exec, then signals, memory, a read-only root, the clock.

use std::time::Duration;

use doze_containers_proto::guest::Op;
use doze_runspec::{ContainerRequest, Resources};

use crate::scenarios::{Tally, signal, start, stats};
use crate::{Image, Vm, command, shell};

pub(crate) fn lifecycle(vm: &mut Vm, image: &Image, t: &mut Tally) {
    println!("freeze, thaw, exec, signals, memory");
    let stdio = start(vm, "l-spin", image, &shell("while :; do :; done"));
    std::thread::sleep(Duration::from_millis(200));
    let before = stats(vm, "l-spin");
    vm.call(Op::Freeze {
        container: "l-spin".into(),
    })
    .unwrap();
    let frozen_a = stats(vm, "l-spin");
    std::thread::sleep(Duration::from_millis(400));
    let frozen_b = stats(vm, "l-spin");
    vm.call(Op::Thaw {
        container: "l-spin".into(),
    })
    .unwrap();
    std::thread::sleep(Duration::from_millis(200));
    let thawed = stats(vm, "l-spin");
    println!(
        "    cpu_usec: running {} -> frozen {} -> 400 ms later {} -> thawed 200 ms {}",
        before.cpu_usec, frozen_a.cpu_usec, frozen_b.cpu_usec, thawed.cpu_usec
    );
    t.check(
        "a frozen container uses no CPU time",
        before.cpu_usec > 100_000 && frozen_b.cpu_usec == frozen_a.cpu_usec,
        (frozen_a.cpu_usec, frozen_b.cpu_usec),
    );
    t.check(
        "a thawed one runs again",
        thawed.cpu_usec > frozen_b.cpu_usec + 100_000,
        thawed.cpu_usec,
    );
    t.check(
        "stats: memory and processes",
        before.memory_bytes > 0 && before.pids == 1,
        &before,
    );

    let spec = vm.spec("x", image, &shell("hostname; cat /proc/1/cmdline | tr '\\0' ' '; echo; ls /proc | grep -c '^[0-9]'; grep CapEff /proc/self/status; echo $$"));
    let exec = vm.exec("l-spin", spec).unwrap();
    let exit = vm.client.wait_exit(&exec).unwrap();
    let out = vm.client.stdout(&exec);
    let lines: Vec<&str> = out.lines().collect();
    t.check(
        "exec joins the container: its host name, its process 1, its capabilities",
        exit.code == 0
            && lines.first() == Some(&"l-spin")
            && lines
                .get(1)
                .is_some_and(|l| l.starts_with("/bin/sh -c while"))
            && lines.get(3) == Some(&"CapEff:\t00000000a80425fb"),
        &out,
    );
    t.check(
        "exec sees the container's processes only",
        lines
            .get(2)
            .is_some_and(|n| n.parse::<u32>().is_ok_and(|n| n <= 4))
            && lines.get(4) != Some(&"1"),
        &out,
    );
    let spec = vm.spec("x", image, &shell("exit 9"));
    let exec = vm.exec("l-spin", spec).unwrap();
    t.check(
        "exec's exit code",
        vm.client.wait_exit(&exec).unwrap().code == 9,
        (),
    );
    let spec = vm.spec("x", image, &command(&["nosuch"]));
    t.check(
        "exec of a missing program is 127",
        vm.exec("l-spin", spec).unwrap_err().exit_code == Some(127),
        (),
    );

    signal(vm, "l-spin", 15, false);
    std::thread::sleep(Duration::from_millis(100));
    t.check(
        "process 1 of a container ignores SIGTERM it has no handler for, as under Docker",
        !vm.client.exits.contains_key(&stdio.0),
        (),
    );
    signal(vm, "l-spin", 9, false);
    let exit = vm.client.wait_exit(&stdio).unwrap();
    t.check("SIGKILL ends it: 137", exit.code == 137 && !exit.oom, exit);
    vm.release("l-spin");

    let stdio = start(
        vm,
        "l-trap",
        image,
        &shell("trap 'echo got TERM; exit 3' TERM; echo up; while :; do sleep 0.05; done"),
    );
    vm.client
        .wait_output(&stdio, |o| o.stdout.starts_with(b"up"))
        .unwrap();
    signal(vm, "l-trap", 15, false);
    let exit = vm.client.wait_exit(&stdio).unwrap();
    t.check(
        "a handled signal: the handler's exit code",
        exit.code == 3 && vm.client.stdout(&stdio) == "up\ngot TERM\n",
        exit,
    );
    vm.release("l-trap");

    let stdio = start(
        vm,
        "l-init",
        image,
        &ContainerRequest {
            init: Some(true),
            ..shell("echo $$; sleep 1000 & sleep 1000")
        },
    );
    vm.client
        .wait_output(&stdio, |o| !o.stdout.is_empty())
        .unwrap();
    signal(vm, "l-init", 15, false);
    let exit = vm.client.wait_exit(&stdio).unwrap();
    t.check(
        "with an init, the program is not process 1 and SIGTERM ends it: 143",
        exit.code == 143 && vm.client.stdout(&stdio).trim() != "1",
        (exit, vm.client.stdout(&stdio)),
    );
    vm.release("l-init");

    let stdio = start(
        vm,
        "l-all",
        image,
        &shell("sleep 1000 & sleep 1000 & echo up; wait"),
    );
    vm.client
        .wait_output(&stdio, |o| !o.stdout.is_empty())
        .unwrap();
    let pids = stats(vm, "l-all").pids;
    signal(vm, "l-all", 9, true);
    let exit = vm.client.wait_exit(&stdio).unwrap();
    t.check(
        "a signal to all: three processes, all gone",
        pids == 3 && exit.code == 137,
        (pids, exit),
    );
    vm.release("l-all");

    let limit = ContainerRequest {
        resources: Resources {
            memory: 16 << 20,
            ..Resources::default()
        },
        ..shell("cat /sys/fs/cgroup/memory.max; tail /dev/zero")
    };
    let (exit, out, _) = vm.run("l-oom", image, &limit);
    t.check(
        "over memory.max: killed, and oom is true",
        exit.code == 137 && exit.oom && out == "16777216\n",
        (exit, &out),
    );
    let (exit, out, _) = vm.run(
        "l-ro",
        image,
        &ContainerRequest {
            read_only_rootfs: true,
            ..shell("touch /x 2>&1; echo $?; touch /dev/shm/x; echo $?")
        },
    );
    t.check(
        "a read-only root, with /dev/shm still writable",
        exit.code == 0 && out.contains("Read-only file system\n1\n0\n"),
        &out,
    );

    let now = 1_900_000_000_u64;
    vm.call(Op::SetClock {
        unix_nanos: now * 1_000_000_000,
    })
    .unwrap();
    let (_, out, _) = vm.run("l-clock", image, &command(&["date", "+%s"]));
    t.check(
        "the clock is set",
        out.trim()
            .parse::<u64>()
            .is_ok_and(|s| (now..now + 5).contains(&s)),
        &out,
    );
    let real = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap();
    vm.call(Op::SetClock {
        unix_nanos: u64::try_from(real.as_nanos()).unwrap(),
    })
    .unwrap();
}

/// `vmtest order`: `out, err, out` written at once by one process, a hundred times: how often the three
/// arrive in the order written. (Standard output and standard error are two pipes; nothing says which was
/// written first once both hold something. Docker 29 on this machine, the same script through `docker run`
/// with both streams on one pipe: 5 in 100 in order.)
pub(crate) fn order(images: &[crate::Image]) {
    let [alpine, ..] = images else { panic!() };
    let mut vm = crate::Vm::boot(&[alpine], 1024);
    let mut seen = std::collections::BTreeMap::<String, u32>::new();
    for n in 0..100 {
        let name = format!("o{n}");
        vm.prepare(&name, alpine);
        let spec = vm.spec(
            &name,
            alpine,
            &crate::shell("echo o1; echo e1 >&2; echo o2"),
        );
        let stdio = vm.start(&name, spec).unwrap();
        vm.client.wait_exit(&stdio).unwrap();
        let merged = String::from_utf8_lossy(&vm.client.output[&stdio.0].merged).replace('\n', " ");
        *seen.entry(merged).or_default() += 1;
        vm.release(&name);
    }
    println!("`echo o1; echo e1 >&2; echo o2`, 100 containers: {seen:?}");
    vm.shutdown();
}
