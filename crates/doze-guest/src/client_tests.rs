//! The client against an agent played by a thread: one control connection and one stream listener, in a
//! temporary directory, on any Unix.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};

use doze_containers_proto::guest::{ContainerStats, Event, Frame};

use super::*;
use crate::stdcopy;

fn line<T: serde::Serialize>(value: &T) -> Vec<u8> {
    wire::encode(value).unwrap()
}

fn agents_hello() -> Vec<u8> {
    line(&Hello {
        proto: doze_containers_proto::GUEST_PROTO,
        peer: "agent".into(),
        version: "0".into(),
        stream: None,
    })
}

fn capabilities() -> Capabilities {
    Capabilities {
        kernel: "6.18.58".into(),
        features: vec!["erofs".into()],
        architectures: vec!["arm64".into()],
        cpus: 2,
        memory_bytes: 1,
    }
}

/// Plays the agent's side of one stream connection: checks the hello, answers, sends frames, reads input to
/// its end and says what it read on standard error.
fn play_stream(listener: &UnixListener) {
    let (conn, _) = listener.accept().unwrap();
    let mut reader = BufReader::new(conn.try_clone().unwrap());
    let mut hello = String::new();
    reader.read_line(&mut hello).unwrap();
    let mut conn = conn;
    if !hello.contains(r#""stream":"t1""#) {
        let fault = Fault::new(ErrorCode::NotFound, "no process has that stream");
        conn.write_all(&line(&Frame::Err { id: 0, fault })).unwrap();
        return;
    }
    conn.write_all(&agents_hello()).unwrap();
    conn.write_all(&stdcopy::frame(Channel::Stdout, b"hello "))
        .unwrap();
    conn.write_all(&stdcopy::frame(Channel::Stderr, b"oops"))
        .unwrap();
    let mut input = Vec::new();
    std::io::Read::read_to_end(&mut reader, &mut input).unwrap();
    conn.write_all(&stdcopy::frame(Channel::Stdout, b"world"))
        .unwrap();
    conn.write_all(&stdcopy::frame(Channel::Stderr, &input))
        .unwrap();
}

#[test]
#[allow(clippy::too_many_lines)] // WHY: one conversation, read top to bottom
fn answers_events_and_streams_are_sorted_out() {
    let dir = tempfile::tempdir().unwrap();
    let streams = dir.path().join("streams.sock");
    let listener = UnixListener::bind(&streams).unwrap();
    let (ours, theirs) = UnixStream::pair().unwrap();
    let agent = std::thread::spawn(move || {
        let mut control = theirs;
        let mut requests = BufReader::new(control.try_clone().unwrap());
        let mut next = || {
            let mut text = String::new();
            requests.read_line(&mut text).unwrap();
            text
        };
        assert_eq!(next(), "{\"proto\":2,\"peer\":\"engine\"}\n");
        control.write_all(&agents_hello()).unwrap();
        control.write_all(b"not a frame\n").unwrap();
        control
            .write_all(&line(&Frame::Ready(capabilities())))
            .unwrap();
        assert_eq!(next(), "{\"id\":1,\"op\":\"stats\"}\n");
        let stats = ContainerStats {
            container: "c".into(),
            memory_bytes: 1,
            cpu_usec: 2,
            pids: 3,
            rx_bytes: None,
            tx_bytes: None,
            read_bytes: None,
            written_bytes: None,
        };
        control
            .write_all(&line(&Frame::Ok {
                id: 1,
                answer: Answer::Stats(vec![stats]),
            }))
            .unwrap();
        assert_eq!(
            next(),
            "{\"id\":2,\"op\":\"release\",\"container\":\"x\"}\n"
        );
        let fault = Fault::new(ErrorCode::NotFound, "No such container: x");
        control
            .write_all(&line(&Frame::Err { id: 2, fault }))
            .unwrap();
        // Two attaches: an unknown ticket is refused, the known one is played.
        play_stream(&listener);
        play_stream(&listener);
        control
            .write_all(&line(&Frame::Event(Event::Pressure {
                level: "some".into(),
            })))
            .unwrap();
        let exited = Event::Exited {
            container: "c".into(),
            stdio: StreamTicket("t1".into()),
            exit_code: 137,
            oom: true,
            dropped_bytes: 9,
        };
        control.write_all(&line(&Frame::Event(exited))).unwrap();
    });
    let mut client = Client::over(ours, &streams).unwrap();
    client.patience = Duration::from_secs(10);
    assert_eq!(client.handshake().unwrap(), capabilities());
    assert!(matches!(client.call(Op::Stats), Ok(Answer::Stats(stats)) if stats.len() == 1));
    assert_eq!(
        client
            .call(Op::Release {
                container: "x".into(),
                volumes: Vec::new(),
            })
            .unwrap_err()
            .code,
        ErrorCode::NotFound
    );
    let refused = client
        .attach(&StreamTicket("zz".into()), Attach::new(false))
        .unwrap_err();
    assert_eq!(
        (refused.code, refused.message.as_str()),
        (ErrorCode::NotFound, "no process has that stream")
    );
    let ticket = StreamTicket("t1".into());
    client.attach(&ticket, Attach::new(false)).unwrap();
    client
        .wait_output(&ticket, |o| o.stderr == b"oops")
        .unwrap();
    client.input(&ticket, b"typed").unwrap();
    // Half-close: the agent's side sees the end of input, and its output still arrives afterwards.
    client.close_input(&ticket).unwrap();
    assert_eq!(
        client.wait_exit(&ticket).unwrap(),
        Exit {
            code: 137,
            oom: true,
            dropped_bytes: 9
        }
    );
    assert_eq!(client.stdout(&ticket), "hello world");
    assert_eq!(client.stderr(&ticket), "oopstyped");
    assert_eq!(client.output[&ticket.0].received, 20);
    assert_eq!(client.pressure, ["some"]);
    assert_eq!(client.noise, ["not a frame"]);
    assert_eq!(client.hello.as_ref().unwrap().peer, "agent");
    agent.join().unwrap();
    // The agent's end is gone: a further call says so instead of hanging.
    let gone = client.call(Op::Stats).unwrap_err();
    assert!(
        gone.message.contains("closed") || gone.message.contains("writing"),
        "{}",
        gone.message
    );
}

#[test]
fn a_refusal_in_place_of_ready_is_the_handshakes_error() {
    let (ours, mut theirs) = UnixStream::pair().unwrap();
    theirs.write_all(&agents_hello()).unwrap();
    let fault = Fault::new(
        ErrorCode::Host,
        "the kernel 5.4 cannot run containers: it lacks erofs",
    );
    theirs
        .write_all(&line(&Frame::NotReady {
            missing: vec!["erofs".into()],
            fault,
        }))
        .unwrap();
    let mut client = Client::over(ours, std::path::Path::new("/nonexistent")).unwrap();
    assert!(
        client
            .handshake()
            .unwrap_err()
            .message
            .contains("lacks erofs")
    );
    assert_eq!(client.not_ready.unwrap().0, ["erofs"]);
}

#[test]
fn a_terminals_stream_is_raw_and_a_big_one_can_be_counted_without_being_kept() {
    let dir = tempfile::tempdir().unwrap();
    let streams = dir.path().join("streams.sock");
    let listener = UnixListener::bind(&streams).unwrap();
    let (ours, _theirs) = UnixStream::pair().unwrap();
    let agent = std::thread::spawn(move || {
        for raw in [true, false] {
            let (mut conn, _) = listener.accept().unwrap();
            let mut hello = String::new();
            BufReader::new(conn.try_clone().unwrap())
                .read_line(&mut hello)
                .unwrap();
            conn.write_all(&agents_hello()).unwrap();
            if raw {
                // Bytes that would be a broken frame header if this were framed.
                conn.write_all(&[9, 9, 9, 9, 0xff, 0xff, 0xff, 0xff, b'\r', b'\n'])
                    .unwrap();
            } else {
                for _ in 0..64 {
                    conn.write_all(&stdcopy::frame(Channel::Stdout, &[7u8; 32 * 1024]))
                        .unwrap();
                }
            }
        }
    });
    let mut client = Client::over(ours, &streams).unwrap();
    let tty = StreamTicket("tty".into());
    client.attach(&tty, Attach::new(true)).unwrap();
    client.wait_output(&tty, |o| o.ended).unwrap();
    assert_eq!(
        client.output["tty"].stdout,
        [9, 9, 9, 9, 0xff, 0xff, 0xff, 0xff, b'\r', b'\n']
    );
    let big = StreamTicket("big".into());
    client
        .attach(
            &big,
            Attach {
                tty: false,
                keep: false,
            },
        )
        .unwrap();
    client.wait_output(&big, |o| o.ended).unwrap();
    assert_eq!(
        (
            client.output["big"].received,
            client.output["big"].stdout.len()
        ),
        (2 << 20, 0)
    );
    agent.join().unwrap();
}
