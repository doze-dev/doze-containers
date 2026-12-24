//! Many streams at once, a very large one, and many connections opened and closed.

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

use doze_containers_proto::StreamTicket;
use doze_containers_proto::guest::Op;
use doze_guest::client::Attach;
use doze_runspec::ContainerRequest;

use crate::transport::knock;
use crate::{Agent, request};

#[test]
#[ignore = "needs root, cgroup v2 and a rootfs: run spikes/e0-containers/guest-boot/test-linux.sh"]
fn fifty_streams_at_once_carry_a_megabyte_each_way_exactly() {
    let mut agent = Agent::start("fifty");
    agent.prepare("c");
    let main = agent.begin("c", &request("sleep 1000")).unwrap();
    let cat = ContainerRequest {
        open_stdin: true,
        command: Some(vec!["cat".into()]),
        ..Default::default()
    };
    let tickets: Vec<StreamTicket> = (0..50).map(|_| agent.exec("c", &cat).unwrap()).collect();
    // Each stream gets its own megabyte: every byte value, shifted by the stream's number.
    let payload = |n: usize| -> Vec<u8> {
        (0..1 << 20)
            .map(|i: usize| ((i * 31 + n * 7 + i / 251) % 256) as u8)
            .collect()
    };
    // Interleaved, a slice at a time, so that all fifty are in flight together.
    for slice in 0..16 {
        for (n, ticket) in tickets.iter().enumerate() {
            let data = payload(n);
            agent
                .client
                .input(ticket, &data[slice * 65536..(slice + 1) * 65536])
                .unwrap();
        }
    }
    for ticket in &tickets {
        agent.client.close_input(ticket).unwrap();
    }
    for (n, ticket) in tickets.iter().enumerate() {
        let (exit, _, err) = agent.wait(ticket);
        assert_eq!(
            (exit.code, exit.dropped_bytes, err.as_str()),
            (0, 0, ""),
            "stream {n}"
        );
        assert!(
            agent.client.output[&ticket.0].stdout == payload(n),
            "stream {n} came back changed"
        );
    }
    agent.signal("c", 9, true);
    agent.wait(&main);
    agent.release("c");
    agent.shutdown();
}

fn agent_memory_kb(agent: &Agent) -> u64 {
    let status = std::fs::read_to_string(format!("/proc/{}/status", agent.pid())).unwrap();
    let line = status.lines().find(|l| l.starts_with("VmRSS:")).unwrap();
    line.split_whitespace().nth(1).unwrap().parse().unwrap()
}

#[test]
#[ignore = "needs root, cgroup v2 and a rootfs: run spikes/e0-containers/guest-boot/test-linux.sh"]
fn a_gigabyte_of_output_passes_through_without_being_held() {
    let mut agent = Agent::start("gigabyte");
    agent.prepare("c");
    let before = agent_memory_kb(&agent);
    let plan = agent.spec("c", &request("head -c 1073741824 /dev/zero"));
    let stdio = agent.ticket();
    agent
        .call(Op::Start {
            container: "c".into(),
            plan: Some(Box::new(plan)),
            stop_signal: 15,
            stop_secs: 0,
            stdio: stdio.clone(),
        })
        .unwrap();
    let began = Instant::now();
    agent
        .client
        .attach(
            &stdio,
            Attach {
                tty: false,
                keep: false,
            },
        )
        .unwrap();
    agent.client.patience = Duration::from_secs(300);
    let exit = agent.client.wait_exit(&stdio).unwrap();
    let seconds = began.elapsed().as_secs_f64();
    let received = agent.client.output[&stdio.0].received;
    let after = agent_memory_kb(&agent);
    println!(
        "1 GiB of stdout over a Unix socket: {:.0} MB/s; the agent's resident memory {before} kB before, {after} kB after",
        1024.0 / seconds
    );
    assert_eq!((exit.code, exit.dropped_bytes, received), (0, 0, 1 << 30));
    assert!(
        after < before + 8192,
        "the agent did not hold the stream: {before} kB to {after} kB"
    );
    agent.release("c");
    agent.shutdown();
}

#[test]
#[ignore = "needs root, cgroup v2 and a rootfs: run spikes/e0-containers/guest-boot/test-linux.sh"]
fn two_hundred_connections_opened_and_closed_leave_nothing() {
    let mut agent = Agent::start("open-close");
    agent.prepare("c");
    let main = agent
        .begin("c", &request("while :; do echo tick; sleep 0.01; done"))
        .unwrap();
    let count = |agent: &Agent, what: &str| {
        std::fs::read_dir(format!("/proc/{}/{what}", agent.pid()))
            .unwrap()
            .count()
    };
    agent.client.detach(&main);
    std::thread::sleep(Duration::from_millis(100));
    let (fds, threads) = (count(&agent, "fd"), count(&agent, "task"));
    for n in 0..200 {
        // Stream connections: attached, read a little, dropped. Every fourth one is a refusal instead.
        if n % 4 == 3 {
            let _ = knock(&agent, b"nonsense\n");
            continue;
        }
        let mut conn = UnixStream::connect(agent.sockets.join("streams.sock")).unwrap();
        conn.write_all(
            format!(
                "{{\"proto\":2,\"peer\":\"engine\",\"stream\":\"{}\"}}\n",
                main.0
            )
            .as_bytes(),
        )
        .unwrap();
        let mut some = [0u8; 64];
        conn.read_exact(&mut some).unwrap();
        drop(conn);
        // The agent notices a dead connection when it next writes to it; give the ticker a tick.
        std::thread::sleep(Duration::from_millis(25));
    }
    for _ in 0..50 {
        // Control connections: opened, greeted, closed.
        agent.reconnect();
    }
    let mut now = (count(&agent, "fd"), count(&agent, "task"));
    for _ in 0..200 {
        if now.0 <= fds + 1 && now.1 <= threads + 1 {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
        now = (count(&agent, "fd"), count(&agent, "task"));
    }
    assert!(
        now.0 <= fds + 1 && now.1 <= threads + 1,
        "descriptors {fds} -> {}, threads {threads} -> {}",
        now.0,
        now.1
    );
    agent.signal("c", 9, true);
    agent
        .client
        .until("the exit", |c| c.exits.contains_key(&main.0))
        .unwrap();
    agent.release("c");
    agent.shutdown();
}
