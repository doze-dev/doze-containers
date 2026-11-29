//! `vmtest tty`: a terminal for a process added to a running container (`docker exec -it`).

use std::time::Duration;

use doze_containers_proto::guest::Op;
use doze_runspec::ContainerRequest;

use crate::scenarios::{Tally, signal, start};
use crate::{Image, Vm, shell};

fn with_tty(script: &str) -> ContainerRequest {
    ContainerRequest {
        tty: true,
        open_stdin: true,
        ..shell(script)
    }
}

pub(crate) fn run(images: &[Image]) {
    let [alpine, ..] = images else { panic!() };
    let mut vm = Vm::boot(&[alpine], 1024);
    let mut t = Tally::new();
    println!("a terminal for exec");
    let main = start(&mut vm, "box", alpine, &shell("sleep 300"));
    // A new terminal is 0 by 0 until someone sets its size, here as under Docker: GNU `stty size` prints
    // "0 0" for that, and busybox (this image) prints "stty: standard input" and exits 0. Recorded from
    // Docker 29 with `docker run -t alpine:3 stty size` and `debian:12-slim`.
    let spec = vm.spec("box", alpine, &with_tty("tty; test -t 0 && test -t 1 && test -t 2 && echo all-three; stty size; read x; stty size"));
    let term = vm
        .exec("box", spec)
        .unwrap_or_else(|f| panic!("exec with a terminal: {}", f.message));
    vm.client
        .wait_output(&term, |o| o.stdout.windows(9).any(|w| w == b"all-three"))
        .unwrap();
    vm.client
        .wait_output(&term, |o| {
            String::from_utf8_lossy(&o.stdout).contains("all-three\r\nstty: standard input\r\n")
        })
        .unwrap_or_else(|_| panic!("{:?}", vm.client.stdout(&term)));
    vm.call(Op::Resize {
        stdio: term.clone(),
        cols: 120,
        rows: 33,
    })
    .unwrap();
    vm.client.input(&term, b"\n").unwrap();
    let exit = vm.client.wait_exit(&term).unwrap();
    let out = vm.client.stdout(&term);
    t.check(
        "exec with a terminal: a pts of the container on all three streams",
        exit.code == 0 && out.contains("/dev/pts/0\r\nall-three\r\n"),
        &out,
    );
    t.check(
        "a new terminal is 0 by 0, and busybox says of it what it says under Docker",
        out.contains("all-three\r\nstty: standard input\r\n"),
        &out,
    );
    t.check(
        "and has the size it is given",
        out.contains("33 120\r\n"),
        &out,
    );
    // Ctrl-C typed at the terminal is SIGINT to its foreground process.
    let spec = vm.spec("box", alpine, &with_tty("echo waiting; exec sleep 100"));
    let term = vm.exec("box", spec).unwrap();
    vm.client
        .wait_output(&term, |o| o.stdout.windows(7).any(|w| w == b"waiting"))
        .unwrap();
    std::thread::sleep(Duration::from_millis(100));
    vm.client.input(&term, &[3]).unwrap();
    let exit = vm.client.wait_exit(&term).unwrap();
    t.check(
        "Ctrl-C at the terminal ends the foreground process with SIGINT",
        exit.code == 130,
        exit.code,
    );
    // A second terminal while the first container's own process has none.
    let spec = vm.spec("box", alpine, &with_tty("tty"));
    let term = vm.exec("box", spec).unwrap();
    let exit = vm.client.wait_exit(&term).unwrap();
    t.check(
        "each exec gets a terminal of its own",
        exit.code == 0 && vm.client.stdout(&term).contains("/dev/pts/"),
        vm.client.stdout(&term),
    );
    signal(&mut vm, "box", 9, true);
    let _ = vm.client.wait_exit(&main);
    vm.release("box");
    vm.shutdown();
    t.finish();
}
