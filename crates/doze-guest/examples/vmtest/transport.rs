//! The transport over vsock: the same as ring b's `transport.rs` checks on Unix sockets, through the harness's
//! Unix-socket-to-vsock bridge and Virtualization.framework.

use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

use doze_containers_proto::guest::{Answer, ContainerState, Op};
use doze_containers_proto::{ErrorCode, StreamTicket};
use doze_guest::client::Attach;
use doze_runspec::ContainerRequest;

use crate::scenarios::{Tally, signal, start};
use crate::{Image, Vm, command, shell};

fn knock(vm: &Vm, hello: &[u8]) -> String {
    let mut conn = UnixStream::connect(vm.sockets.join("streams.sock")).unwrap();
    conn.write_all(hello).unwrap();
    let mut line = String::new();
    let _ = BufReader::new(conn).read_line(&mut line);
    line
}

fn reconnect(vm: &mut Vm, image: &Image, t: &mut Tally) {
    for c in ["v-stays", "v-ends"] {
        vm.prepare(c, image);
    }
    let stays = start_prepared(
        vm,
        "v-stays",
        image,
        &shell("n=0; while :; do n=$((n+1)); echo line $n; sleep 0.02; done"),
    );
    let ends = start_prepared(
        vm,
        "v-ends",
        image,
        &shell("sleep 0.3; echo last words; exit 7"),
    );
    vm.client
        .wait_output(&stays, |o| o.stdout.starts_with(b"line 1\n"))
        .unwrap();
    let seen_before = vm.client.stdout(&stays).lines().count();
    vm.client.close();
    std::thread::sleep(Duration::from_millis(800));
    vm.reconnect();
    t.check(
        "a returning engine is greeted with ready again",
        vm.capabilities.kernel.starts_with("6."),
        &vm.capabilities.kernel,
    );
    let told = vm.client.until("the exit that happened meanwhile", |c| {
        c.exits.contains_key(&ends.0)
    });
    t.check(
        "the exit that happened meanwhile is delivered",
        told.is_ok()
            && vm.client.exits[&ends.0].code == 7
            && vm.client.exits[&ends.0].dropped_bytes == 0,
        &vm.client.exits,
    );
    let Ok(Answer::Listed(all)) = vm.call(Op::List) else {
        panic!("list")
    };
    let state = |name: &str| {
        all.iter()
            .find(|l| l.container == name)
            .map(|l| (l.state, l.exited))
    };
    t.check(
        "list: one running, one exited with its code",
        state("v-stays") == Some((ContainerState::Running, None))
            && state("v-ends") == Some((ContainerState::Exited, Some((7, false)))),
        &all,
    );
    vm.client.attach(&ends, Attach::new(false)).unwrap();
    vm.client.wait_output(&ends, |o| o.ended).unwrap();
    t.check(
        "the ended one's output was kept for the engine",
        vm.client.stdout(&ends) == "last words\n",
        vm.client.stdout(&ends),
    );
    vm.client.attach(&stays, Attach::new(false)).unwrap();
    vm.client
        .wait_output(&stays, |o| o.stdout.len() > 200)
        .unwrap();
    let first: usize = vm
        .client
        .stdout(&stays)
        .lines()
        .next()
        .unwrap()
        .trim_start_matches("line ")
        .parse()
        .unwrap();
    t.check(
        "the running one's output since then was kept, and goes on",
        first >= seen_before && first < seen_before + 20,
        (first, seen_before),
    );
    signal(vm, "v-stays", 9, true);
    vm.client.wait_exit(&stays).unwrap();
    vm.release("v-stays");
    vm.release("v-ends");
}

fn start_prepared(
    vm: &mut Vm,
    container: &str,
    image: &Image,
    request: &ContainerRequest,
) -> StreamTicket {
    let plan = vm.spec(container, image, request);
    vm.start(container, plan)
        .unwrap_or_else(|fault| panic!("start {container}: {}", fault.message))
}

fn refusals(vm: &mut Vm, image: &Image, t: &mut Tally) {
    let cat = ContainerRequest {
        open_stdin: true,
        ..command(&["cat"])
    };
    let main = start(vm, "v-cat", image, &cat);
    vm.client.input(&main, b"before\n").unwrap();
    vm.client
        .wait_output(&main, |o| o.stdout == b"before\n")
        .unwrap();
    let hello = |ticket: &str| {
        format!("{{\"proto\":2,\"peer\":\"engine\",\"stream\":\"{ticket}\"}}\n").into_bytes()
    };
    let cases: Vec<(&str, Vec<u8>, &str)> = vec![
        ("a ticket in use", hello(&main.0), "conflict"),
        ("an unknown ticket", hello("never-issued"), "not-found"),
        (
            "another protocol number",
            b"{\"proto\":7,\"peer\":\"engine\",\"stream\":\"x\"}\n".to_vec(),
            "protocol",
        ),
        (
            "a hello with no ticket",
            b"{\"proto\":2,\"peer\":\"engine\"}\n".to_vec(),
            "invalid",
        ),
        ("garbage", b"GET / HTTP/1.1\r\n\r\n".to_vec(), "invalid"),
        (
            "bytes that are not text",
            b"\x00\x01\x02\xff\n".to_vec(),
            "invalid",
        ),
        ("a hello with no end", vec![b'x'; 5000], "invalid"),
    ];
    for (what, bytes, code) in cases {
        let line = knock(vm, &bytes);
        t.check(
            &format!("a stream connection with {what} is refused: {code}"),
            line.starts_with(&format!(
                "{{\"err\":{{\"id\":0,\"fault\":{{\"code\":\"{code}\""
            )),
            &line,
        );
    }
    vm.client.input(&main, b"after\n").unwrap();
    let undisturbed = vm
        .client
        .wait_output(&main, |o| o.stdout == b"before\nafter\n");
    t.check(
        "none of it disturbed the stream attached all along",
        undisturbed.is_ok(),
        vm.client.stdout(&main),
    );
    // Half-close: the end of input reaches the process, and its output still comes.
    vm.client.close_input(&main).unwrap();
    let exit = vm.client.wait_exit(&main).unwrap();
    t.check(
        "standard input's end reaches the process while the connection stays for output",
        exit.code == 0,
        exit,
    );
    let line = knock(vm, &hello(&main.0));
    t.check(
        "a ticket whose stream was delivered is no longer a ticket",
        line.contains("\"code\":\"not-found\""),
        &line,
    );
    vm.release("v-cat");
}

fn slow_reader(vm: &mut Vm, image: &Image, t: &mut Tally) {
    let script = "n=$(wc -c); echo read $n; sleep 0.2; echo and then more; echo to stderr >&2";
    let stdio = start(
        vm,
        "v-half",
        image,
        &ContainerRequest {
            open_stdin: true,
            ..shell(script)
        },
    );
    vm.client.input(&stdio, &[b'x'; 70_000]).unwrap();
    std::thread::sleep(Duration::from_millis(150));
    let silent = vm.client.stdout(&stdio).is_empty();
    vm.client.close_input(&stdio).unwrap();
    let exit = vm.client.wait_exit(&stdio).unwrap();
    let (out, err) = (vm.client.stdout(&stdio), vm.client.stderr(&stdio));
    t.check(
        "half-close over vsock: 70,000 bytes in, the end of input, then output on both streams",
        silent && exit.code == 0 && out == "read 70000\nand then more\n" && err == "to stderr\n",
        (&out, &err),
    );
    vm.release("v-half");
}

fn fifty(vm: &mut Vm, image: &Image, t: &mut Tally) {
    let main = start(vm, "v-fifty", image, &command(&["sleep", "1000"]));
    let cat = ContainerRequest {
        open_stdin: true,
        ..command(&["cat"])
    };
    let tickets: Vec<StreamTicket> = (0..50)
        .map(|_| start_exec(vm, "v-fifty", image, &cat))
        .collect();
    let payload = |n: usize| -> Vec<u8> {
        (0..1 << 20)
            .map(|i: usize| ((i * 31 + n * 7 + i / 251) % 256) as u8)
            .collect()
    };
    let began = Instant::now();
    for slice in 0..16 {
        for (n, ticket) in tickets.iter().enumerate() {
            let data = payload(n);
            vm.client
                .input(ticket, &data[slice * 65536..(slice + 1) * 65536])
                .unwrap();
        }
    }
    for ticket in &tickets {
        vm.client.close_input(ticket).unwrap();
    }
    let mut exact = 0;
    for (n, ticket) in tickets.iter().enumerate() {
        let exit = vm.client.wait_exit(ticket).unwrap();
        if exit.code == 0
            && exit.dropped_bytes == 0
            && vm.client.output[&ticket.0].stdout == payload(n)
        {
            exact += 1;
        }
        vm.client.output.remove(&ticket.0);
    }
    println!(
        "    50 streams, 1 MiB each way: {:.1} s",
        began.elapsed().as_secs_f64()
    );
    t.check(
        "50 concurrent exec streams carry 1 MiB each way, byte for byte",
        exact == 50,
        exact,
    );
    signal(vm, "v-fifty", 9, true);
    vm.client.wait_exit(&main).unwrap();
    vm.release("v-fifty");
}

fn start_exec(
    vm: &mut Vm,
    container: &str,
    image: &Image,
    request: &ContainerRequest,
) -> StreamTicket {
    let plan = vm.spec(container, image, request);
    vm.exec(container, plan)
        .unwrap_or_else(|fault| panic!("exec {container}: {}", fault.message))
}

/// What the guest has free, in kB, as a container sees it in /proc/meminfo.
fn available(vm: &mut Vm, image: &Image, name: &str) -> u64 {
    if std::env::var_os("DOZE_MEMINFO").is_some() {
        let (_, all, _) = vm.run(&format!("{name}-all"), image, &shell("grep -E 'MemFree|MemAvail|^Cached|Buffers|AnonPages|Slab|SReclaim|SUnreclaim|Shmem:|KernelStack|PageTables|Percpu' /proc/meminfo | tr -s ' ' | tr '\n' ';'"));
        println!("    {all}");
    }
    let (_, out, _) = vm.run(name, image, &shell("grep MemAvailable /proc/meminfo"));
    out.split_whitespace().nth(1).unwrap().parse().unwrap()
}

fn gigabyte(vm: &mut Vm, image: &Image, t: &mut Tally) {
    let before = available(vm, image, "v-mem1");
    vm.prepare("v-gib", image);
    let plan = vm.spec("v-gib", image, &shell("head -c 1073741824 /dev/zero"));
    let stdio = vm.ticket();
    vm.call(Op::Start {
        container: "v-gib".into(),
        plan: Some(Box::new(plan)),
        stop_signal: 15,
        stop_secs: 0,
        stdio: stdio.clone(),
    })
    .unwrap();
    let began = Instant::now();
    vm.client
        .attach(
            &stdio,
            Attach {
                tty: false,
                keep: false,
            },
        )
        .unwrap();
    let patience = std::mem::replace(&mut vm.client.patience, Duration::from_secs(600));
    let exit = vm.client.wait_exit(&stdio).unwrap();
    vm.client.patience = patience;
    let seconds = began.elapsed().as_secs_f64();
    let received = vm.client.output[&stdio.0].received;
    vm.release("v-gib");
    // The kernel keeps a closed vsock connection's buffers until the other side has acknowledged the close or
    // 8 s have passed (tens of MiB after a stream this size, in no meminfo category but MemFree; the agent's
    // own memory, AnonPages, does not move). So: how much is missing at once, and when it is back.
    let at_once = available(vm, image, "v-mem2");
    let mut after = at_once;
    let mut waited = 0;
    while after + 32_768 <= before && waited < 20 {
        std::thread::sleep(Duration::from_secs(1));
        waited += 1;
        after = available(vm, image, &format!("v-mem2-{waited}"));
    }
    println!(
        "    1 GiB of stdout over vsock: {:.0} MB/s ({seconds:.1} s); guest MemAvailable {before} kB before, {at_once} kB at once after, {after} kB {waited} s later",
        1024.0 / seconds
    );
    t.check(
        "1 GiB of output arrives whole and is not held in the guest",
        exit.code == 0 && exit.dropped_bytes == 0 && received == 1 << 30 && after + 32_768 > before,
        (exit, received, before, after),
    );
}

fn open_close(vm: &mut Vm, image: &Image, t: &mut Tally) {
    let main = start(
        vm,
        "v-tick",
        image,
        &shell("while :; do echo tick; sleep 0.01; done"),
    );
    vm.client.detach(&main);
    let mut read = 0;
    for n in 0..200 {
        if n % 4 == 3 {
            let _ = knock(vm, b"nonsense\n");
            continue;
        }
        let mut conn = UnixStream::connect(vm.sockets.join("streams.sock")).unwrap();
        conn.write_all(
            format!(
                "{{\"proto\":2,\"peer\":\"engine\",\"stream\":\"{}\"}}\n",
                main.0
            )
            .as_bytes(),
        )
        .unwrap();
        let mut some = [0u8; 64];
        if conn.read_exact(&mut some).is_ok() {
            read += 1;
        }
        drop(conn);
        std::thread::sleep(Duration::from_millis(30));
    }
    for _ in 0..20 {
        vm.reconnect();
    }
    let alive = matches!(vm.call(Op::Stats), Ok(Answer::Stats(stats)) if stats.len() == 1);
    t.check(
        "200 stream connections and 20 control connections opened and closed; the agent serves on",
        read == 150 && alive,
        read,
    );
    signal(vm, "v-tick", 9, true);
    vm.client
        .until("the exit", |c| c.exits.contains_key(&main.0))
        .unwrap();
    vm.release("v-tick");
    let gone = vm
        .call(Op::Release {
            container: "v-tick".into(),
            volumes: Vec::new(),
        })
        .unwrap_err();
    assert_eq!(gone.code, ErrorCode::NotFound);
}

pub(crate) fn transport(vm: &mut Vm, image: &Image, t: &mut Tally) {
    println!("the transport: vsock, reconnects, streams");
    reconnect(vm, image, t);
    refusals(vm, image, t);
    slow_reader(vm, image, t);
    fifty(vm, image, t);
    gigabyte(vm, image, t);
    open_close(vm, image, t);
}
