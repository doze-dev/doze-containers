//! The first scenarios: alpine's files and exit codes, the start failures Docker names, and the streams.

use doze_containers_proto::guest::Op;
use doze_runspec::ContainerRequest;

use super::{Tally, start};
use crate::{Image, Vm, command, shell};

pub(super) fn alpine(vm: &mut Vm, image: &Image, t: &mut Tally) {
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

pub(super) fn failures(vm: &mut Vm, image: &Image, t: &mut Tally) {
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

pub(super) fn streams(vm: &mut Vm, image: &Image, t: &mut Tally) {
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
