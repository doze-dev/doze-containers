//! The client against a recorded conversation.

use super::*;
use doze_containers_proto::guest::ContainerStats;

fn line<T: serde::Serialize>(value: &T) -> Vec<u8> {
    wire::encode(value).unwrap()
}

#[test]
#[allow(clippy::too_many_lines)] // WHY: one recorded conversation, read top to bottom
fn answers_output_and_exits_are_sorted_out_of_one_stream() {
    let caps = Capabilities {
        kernel: "6.18.58".into(),
        features: vec!["erofs".into()],
        architectures: vec!["arm64".into()],
        cpus: 2,
        memory_bytes: 1,
    };
    let mut wire_bytes = Vec::new();
    wire_bytes.extend(line(&Hello {
        proto: 1,
        peer: "agent".into(),
        version: "0".into(),
        stream: None,
    }));
    wire_bytes.extend(b"[  0.1] a kernel line\n");
    wire_bytes.extend(line(&Frame::Ready(caps.clone())));
    wire_bytes.extend(mux::data_lines("t1", Channel::Stdout, b"hello "));
    wire_bytes.extend(line(&Frame::Ok {
        id: 1,
        answer: Answer::Stats(vec![ContainerStats {
            container: "c".into(),
            memory_bytes: 1,
            cpu_usec: 2,
            pids: 3,
        }]),
    }));
    wire_bytes.extend(mux::data_lines("t1", Channel::Stderr, b"oops"));
    wire_bytes.extend(mux::data_lines("t1", Channel::Stdout, b"world"));
    wire_bytes.extend(line(&Frame::Err {
        id: 2,
        fault: Fault::new(ErrorCode::NotFound, "No such container: x"),
    }));
    wire_bytes.extend(mux::end_line("t1", Channel::Stdout));
    wire_bytes.extend(mux::end_line("t1", Channel::Stderr));
    wire_bytes.extend(line(&Frame::Event(Event::Exited {
        container: "c".into(),
        stdio: StreamTicket("t1".into()),
        exit_code: 137,
        oom: true,
    })));
    let mut sent = Vec::new();
    let mut client = Client::new(io::Cursor::new(wire_bytes), &mut sent);
    client.patience = Duration::from_secs(5);
    assert_eq!(client.handshake().unwrap(), caps);
    assert!(matches!(client.call(Op::Stats), Ok(Answer::Stats(stats)) if stats.len() == 1));
    let fault = client
        .call(Op::Release {
            container: "x".into(),
        })
        .unwrap_err();
    assert_eq!(fault.code, ErrorCode::NotFound);
    let ticket = StreamTicket("t1".into());
    assert_eq!(
        client.wait_exit(&ticket, 2).unwrap(),
        Exit {
            code: 137,
            oom: true
        }
    );
    assert_eq!(client.stdout(&ticket), "hello world");
    assert_eq!(client.stderr(&ticket), "oops");
    assert_eq!(client.noise, ["[  0.1] a kernel line"]);
    assert_eq!(client.hello.as_ref().unwrap().peer, "agent");
    // The channel is at its end: a further wait says so instead of hanging.
    let gone = client.call(Op::Stats).unwrap_err();
    assert!(gone.message.contains("closed"), "{}", gone.message);
    drop(client);
    let sent = String::from_utf8(sent).unwrap();
    let lines: Vec<&str> = sent.lines().collect();
    assert_eq!(lines[0], r#"{"proto":1,"peer":"engine"}"#);
    assert_eq!(lines[1], r#"{"id":1,"op":"stats"}"#);
    assert_eq!(lines[2], r#"{"id":2,"op":"release","container":"x"}"#);
}

#[test]
fn a_refusal_in_place_of_ready_is_the_handshakes_error() {
    let mut wire_bytes = line(&Hello {
        proto: 1,
        peer: "agent".into(),
        version: String::new(),
        stream: None,
    });
    let fault = Fault::new(
        ErrorCode::Host,
        "the kernel 5.4 cannot run containers: it lacks erofs",
    );
    wire_bytes.extend(line(&Frame::NotReady {
        missing: vec!["erofs".into()],
        fault,
    }));
    let mut client = Client::new(io::Cursor::new(wire_bytes), Vec::new());
    assert!(
        client
            .handshake()
            .unwrap_err()
            .message
            .contains("lacks erofs")
    );
    assert_eq!(client.not_ready.unwrap().0, ["erofs"]);
}
