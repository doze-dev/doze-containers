//! What the engine tells, as a client sees it over the control socket: a pull's steps on `events` for every
//! client, with the image named; a log read with each line's time; network bytes in a `stats` sample; and the
//! client's name on a wake it asked for.

use std::io::Read;
use std::sync::Arc;
use std::time::Duration;

use doze_containers_client::Client;
use doze_containers_proto::control::{Answer, EventKind, Op, PullProgress, Sleep};
use doze_fs::sim::SimFs;
use doze_runspec::NetworkMode;

use super::doze::listening;
use super::net::{on, up};
use crate::testkit::{IMAGE, World, config, engine as open};

#[test]
fn a_pull_is_told_on_events_to_every_client_with_the_image_it_is() {
    let (fs, world) = (SimFs::new(), Arc::new(World::default()));
    let engine = open(&fs, &world, config());
    let (_, live) = engine.subscribe(None);
    engine.pull(IMAGE, None, &mut |_| {}).unwrap();
    let steps: Vec<PullProgress> = live
        .try_iter()
        .filter_map(|h| crate::control::event_of(&engine, &h))
        .filter_map(|e| match e.kind {
            EventKind::Pull(p) => Some(p),
            _ => None,
        })
        .collect();
    assert!(
        matches!(steps.first(), Some(PullProgress::Resolved { reference: Some(r), .. }) if r == IMAGE),
        "{steps:?}"
    );
    let layers = steps
        .iter()
        .filter(|p| matches!(p, PullProgress::Layer { .. }))
        .count();
    assert!(layers > 0, "{steps:?}");
    assert!(steps.iter().all(|p| match p {
        PullProgress::Layer { reference, .. } => reference.as_deref() == Some(IMAGE),
        _ => true,
    }));
    assert!(matches!(steps.last(), Some(PullProgress::Ready(_))));
    // The same image again within the minute asks no registry, and tells nothing. Asked for its own platform:
    // with none, the host's is meant, and on a host of another architecture than the image that is a new pull.
    let platform = engine.images()[0].platform.clone();
    engine.pull(IMAGE, Some(platform), &mut |_| {}).unwrap();
    assert_eq!(live.try_iter().count(), 0);
}

fn read_logs(client: &mut Client, id: &str, timestamps: bool) -> String {
    let op = Op::ContainerLogs {
        container: id.to_owned(),
        follow: false,
        tail: None,
        timestamps,
    };
    let Ok(Answer::Stream(ticket)) = client.call(op) else {
        panic!("no stream");
    };
    let mut stream = client.open(&ticket).unwrap();
    let mut bytes = Vec::new();
    stream.read_to_end(&mut bytes).unwrap();
    String::from_utf8_lossy(&bytes).into_owned()
}

#[test]
fn a_log_read_over_the_control_socket_carries_each_lines_time_when_asked() {
    let (_, _world, engine) = up();
    let id = on(&engine, "web", NetworkMode::Bridge, "", Sleep::Never);
    // 2026-12-07T10:00:00.123456789Z, as the engine stamps a line.
    let log = engine.log(&id).unwrap();
    log.write(0, 1, b"hello\n", 1_796_637_600_123_456_789)
        .unwrap();
    log.finish(0).unwrap();
    let path = listening(&engine, "e1c-logs");
    let mut client = Client::connect_as(&path, "cli", "0").unwrap();
    let bare = read_logs(&mut client, &id, false);
    assert!(
        bare.ends_with("hello\n") && !bare.contains("2026"),
        "{bare:?}"
    );
    let stamped = read_logs(&mut client, &id, true);
    assert!(
        stamped.contains("2026-12-07T10:00:00.123456789Z hello\n"),
        "{stamped:?}"
    );
}

#[test]
fn a_stats_sample_carries_each_containers_network_bytes() {
    let (_, _world, engine) = up();
    let id = on(&engine, "web", NetworkMode::Bridge, "", Sleep::Never);
    let path = listening(&engine, "e1c-stats");
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut client = Client::connect_as(&path, "top", "0").unwrap();
        let _ = client.stats(Some(250), |_, view| tx.send(view).is_ok());
    });
    let sample = rx.recv_timeout(Duration::from_secs(10)).unwrap();
    let web = sample.containers.iter().find(|c| c.id == id).unwrap();
    assert!(
        web.net_rx_bytes.is_some_and(|b| b % 1500 == 0 && b > 0),
        "{web:?}"
    );
    assert!(
        web.net_tx_bytes.is_some_and(|b| b % 900 == 0 && b > 0),
        "{web:?}"
    );
}

#[test]
fn a_wake_asked_over_the_control_socket_names_the_client_from_its_hello() {
    let (_, _world, engine) = up();
    let path = listening(&engine, "e1c-wake");
    let mut client = Client::connect_as(&path, "top", "0").unwrap();
    let Ok(Answer::Engine(view)) = client.call(Op::EngineWake) else {
        panic!("not woken");
    };
    let woke = view.last_wake.unwrap();
    assert_eq!(woke.client.as_deref(), Some("top"));
    // Setting the warm window over the socket answers the engine with it.
    let Ok(Answer::Engine(view)) = client.call(Op::EngineWarm { secs: Some(600) }) else {
        panic!("not set");
    };
    assert_eq!(view.warm_secs, Some(600));
}
