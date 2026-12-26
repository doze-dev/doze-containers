//! The two kinds of connection: a control channel that goes away and comes back, and one stream connection per
//! process, raw, with standard input's end separate from the output's.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::time::Duration;

use doze_containers_proto::ErrorCode;
use doze_containers_proto::guest::{Answer, ContainerState, Op};
use doze_guest::client::Attach;
use doze_runspec::ContainerRequest;

use crate::{Agent, request};

fn listed(agent: &mut Agent) -> Vec<doze_containers_proto::guest::Listing> {
    match agent.call(Op::List) {
        Ok(Answer::Listed(all)) => all,
        other => panic!("{other:?}"),
    }
}

#[test]
#[ignore = "needs root, cgroup v2 and a rootfs: run spikes/e0-containers/guest-boot/test-linux.sh"]
fn the_engine_goes_away_and_comes_back() {
    let mut agent = Agent::start("reconnect");
    for c in ["stays", "ends", "idle"] {
        agent.prepare(c);
    }
    // One container that runs on and prints, one that will exit while nobody is connected.
    let stays = agent
        .begin(
            "stays",
            &request("n=0; while :; do n=$((n+1)); echo line $n; sleep 0.02; done"),
        )
        .unwrap();
    let ends = agent
        .begin("ends", &request("sleep 0.3; echo last words; exit 7"))
        .unwrap();
    agent
        .client
        .wait_output(&stays, |o| o.stdout.starts_with(b"line 1\n"))
        .unwrap();
    let seen_before = agent.client.stdout(&stays).lines().count();

    // The engine exits: its control connection and every stream connection close.
    agent.client.close();
    std::thread::sleep(Duration::from_millis(700));
    assert!(
        std::fs::read_to_string(agent.cgroup.join("stays/cgroup.procs"))
            .unwrap()
            .lines()
            .count()
            >= 1,
        "the container ran on"
    );

    // It comes back: greeted afresh, told of the exit it missed, and able to see what is there.
    agent.reconnect();
    assert!(
        agent.capabilities.features.iter().any(|f| f == "cgroup2"),
        "ready again"
    );
    agent
        .client
        .until("the exit that happened meanwhile", |c| {
            c.exits.contains_key(&ends.0)
        })
        .unwrap();
    assert_eq!(
        (
            agent.client.exits[&ends.0].code,
            agent.client.exits[&ends.0].dropped_bytes
        ),
        (7, 0)
    );
    let all = listed(&mut agent);
    let of = |name: &str| all.iter().find(|l| l.container == name).unwrap();
    assert_eq!(
        (of("idle").state, of("idle").exited),
        (ContainerState::Prepared, None)
    );
    assert_eq!(
        (of("ends").state, of("ends").exited),
        (ContainerState::Exited, Some((7, false)))
    );
    assert_eq!(of("stays").state, ContainerState::Running);
    let process = &of("stays").processes[0];
    assert!(
        process.first && process.stdio == stays && process.buffered_bytes > 0,
        "{process:?}"
    );

    // The streams can be attached to again: the one that ended still has its last words, once; the one that
    // runs has what it printed while nobody listened, and goes on.
    agent.client.attach(&ends, Attach::new(false)).unwrap();
    agent.client.wait_output(&ends, |o| o.ended).unwrap();
    assert_eq!(agent.client.stdout(&ends), "last words\n");
    assert_eq!(
        agent
            .client
            .attach(&ends, Attach::new(false))
            .unwrap_err()
            .code,
        ErrorCode::NotFound,
        "delivered: gone"
    );
    agent.client.attach(&stays, Attach::new(false)).unwrap();
    agent
        .client
        .wait_output(&stays, |o| o.stdout.len() > 200)
        .unwrap();
    let first: u32 = agent
        .client
        .stdout(&stays)
        .lines()
        .next()
        .unwrap()
        .trim_start_matches("line ")
        .parse()
        .unwrap();
    assert!(
        first as usize >= seen_before,
        "what was printed meanwhile was kept, from line {first} on"
    );
    agent.signal("stays", 9, true);
    assert_eq!(agent.wait(&stays).0.code, 137);
    for c in ["stays", "ends", "idle"] {
        agent.release(c);
    }
    agent.shutdown();
}

#[test]
#[ignore = "needs root, cgroup v2 and a rootfs: run spikes/e0-containers/guest-boot/test-linux.sh"]
fn output_after_the_engine_left_is_kept_up_to_a_megabyte_and_the_rest_is_counted() {
    let mut agent = Agent::start("backlog");
    agent.prepare("c");
    // 3 MiB of numbered lines, then it waits.
    let plan = agent.spec(
        "c",
        &request("seq -w 1 393216 | sed 's/^/n/'; echo done >&2; sleep 100"),
    );
    let stdio = agent.ticket();
    let op = Op::Start {
        container: "c".into(),
        plan: Some(Box::new(plan)),
        stop_signal: 15,
        stop_secs: 0,
        stdio: stdio.clone(),
    };
    agent.call(op).unwrap();
    // Before the first connection the process waits with the rest, and nothing is lost.
    let mut process = listed(&mut agent)[0].processes[0].clone();
    for _ in 0..500 {
        if process.buffered_bytes >= 1 << 20 {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
        process = listed(&mut agent)[0].processes[0].clone();
    }
    assert!(process.buffered_bytes >= 1 << 20, "{process:?}");
    assert_eq!(process.dropped_bytes, 0, "{process:?}");
    // The engine goes away: nobody is waited for any more, and the process runs on.
    agent.client.close();
    std::thread::sleep(Duration::from_millis(700));
    agent.reconnect();
    for _ in 0..500 {
        if process.buffered_bytes + process.dropped_bytes >= 393_216 * 8 {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
        process = listed(&mut agent)[0].processes[0].clone();
    }
    assert!(process.buffered_bytes <= (1 << 20) + 40_000, "{process:?}");
    assert!(process.dropped_bytes >= 2 << 20, "{process:?}");
    // Whoever attaches gets the end of it, in order.
    agent.client.attach(&stdio, Attach::new(false)).unwrap();
    agent
        .client
        .wait_output(&stdio, |o| {
            o.stdout.ends_with(b"n393216\n") && o.stderr == b"done\n"
        })
        .unwrap();
    let kept = agent.client.stdout(&stdio);
    // Frames are what the pipe gave, not lines: the first line kept may have lost its head.
    assert_eq!(
        kept.len() as u64,
        393_216 * 8 - process.dropped_bytes,
        "kept plus dropped is everything"
    );
    let whole = kept.split_once('\n').map_or("", |(_, rest)| rest);
    let numbers: Vec<u32> = whole
        .lines()
        .map(|l| l.trim_start_matches('n').parse().unwrap())
        .collect();
    assert!(
        numbers.windows(2).all(|w| w[1] == w[0] + 1),
        "no gaps in what was kept"
    );
    agent.signal("c", 9, true);
    let exit = agent.client.wait_exit(&stdio).unwrap();
    assert_eq!(
        (exit.code, exit.dropped_bytes),
        (137, process.dropped_bytes),
        "the exit says what was thrown away"
    );
    agent.release("c");
    agent.shutdown();
}

/// A raw stream connection that sends `hello` and returns the agent's one line of answer.
pub(crate) fn knock(agent: &Agent, hello: &[u8]) -> String {
    let mut conn = UnixStream::connect(agent.sockets.join("streams.sock")).unwrap();
    conn.write_all(hello).unwrap();
    let mut line = String::new();
    BufReader::new(conn).read_line(&mut line).unwrap();
    line
}

#[test]
#[ignore = "needs root, cgroup v2 and a rootfs: run spikes/e0-containers/guest-boot/test-linux.sh"]
fn a_stream_connection_that_should_not_be_is_refused_and_disturbs_nothing() {
    let mut agent = Agent::start("refusals");
    agent.prepare("c");
    let main = agent
        .begin(
            "c",
            &ContainerRequest {
                open_stdin: true,
                command: Some(vec!["cat".into()]),
                ..Default::default()
            },
        )
        .unwrap();
    agent.client.input(&main, b"before\n").unwrap();
    agent
        .client
        .wait_output(&main, |o| o.stdout == b"before\n")
        .unwrap();

    let hello = |ticket: &str| {
        format!("{{\"proto\":2,\"peer\":\"engine\",\"stream\":\"{ticket}\"}}\n").into_bytes()
    };
    let refused = |line: String, code: &str| {
        assert!(
            line.starts_with(&format!(
                "{{\"err\":{{\"id\":0,\"fault\":{{\"code\":\"{code}\""
            )),
            "{line}"
        )
    };
    refused(knock(&agent, &hello(&main.0)), "conflict"); // the ticket is in use
    refused(knock(&agent, &hello("never-issued")), "not-found");
    refused(
        knock(
            &agent,
            b"{\"proto\":7,\"peer\":\"engine\",\"stream\":\"x\"}\n",
        ),
        "protocol",
    );
    refused(
        knock(&agent, b"{\"proto\":2,\"peer\":\"engine\"}\n"),
        "invalid",
    ); // no ticket
    refused(
        knock(
            &agent,
            b"{\"proto\":2,\"peer\":\"engine\",\"stream\":\"../etc\"}\n",
        ),
        "invalid",
    );
    refused(knock(&agent, b"GET / HTTP/1.1\r\n\r\n"), "invalid");
    refused(knock(&agent, b"\x00\x01\x02\xff\n"), "invalid");
    refused(knock(&agent, &[b'x'; 5000]), "invalid"); // a hello with no end
    // One that connects and says nothing holds a thread for a while and nothing else.
    let silent = UnixStream::connect(agent.sockets.join("streams.sock")).unwrap();

    // A ticket whose process ended and whose output was delivered is no longer a ticket.
    let short = agent.exec("c", &request("echo short")).unwrap();
    assert_eq!(agent.wait(&short).1, "short\n");
    refused(knock(&agent, &hello(&short.0)), "not-found");

    // None of that touched the stream that was attached all along, or the control channel.
    agent.client.input(&main, b"after\n").unwrap();
    agent
        .client
        .wait_output(&main, |o| o.stdout == b"before\nafter\n")
        .unwrap();
    assert!(matches!(agent.call(Op::Stats), Ok(Answer::Stats(stats)) if stats.len() == 1));
    agent.client.close_input(&main).unwrap();
    assert_eq!(agent.wait(&main).0.code, 0);
    drop(silent);
    agent.release("c");
    agent.shutdown();
}

#[test]
#[ignore = "needs root, cgroup v2 and a rootfs: run spikes/e0-containers/guest-boot/test-linux.sh"]
fn standard_input_ends_and_the_output_goes_on() {
    let mut agent = Agent::start("half-close");
    agent.prepare("c");
    // The program reads its input to the end, and only then says what it read, slowly.
    let script = "n=$(wc -c); echo read $n; sleep 0.2; echo and then more; echo to stderr >&2";
    let stdio = agent
        .begin(
            "c",
            &ContainerRequest {
                open_stdin: true,
                ..request(script)
            },
        )
        .unwrap();
    agent.client.input(&stdio, &[b'x'; 70_000]).unwrap();
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(agent.client.stdout(&stdio), "", "it is still reading");
    agent.client.close_input(&stdio).unwrap();
    let (exit, out, err) = agent.wait(&stdio);
    assert_eq!(exit.code, 0);
    assert_eq!(out, "read 70000\nand then more\n");
    assert_eq!(err, "to stderr\n");
    // A program starts with no signal ignored: the agent's own ignoring of SIGPIPE does not leak into it.
    let direct = ContainerRequest {
        command: Some(vec![
            "grep".into(),
            "SigIgn".into(),
            "/proc/self/status".into(),
        ]),
        ..Default::default()
    };
    let stdio = agent.begin("c", &direct).unwrap();
    assert!(
        agent
            .wait(&stdio)
            .1
            .trim_end()
            .ends_with("0000000000000000")
    );
    agent.release("c");
    agent.shutdown();
}
