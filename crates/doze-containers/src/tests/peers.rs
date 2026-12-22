//! Containers that share a network of their own sleep and wake together (`engine/peers.rs`): a sleeper has no name
//! for a neighbour to reach it by.

use std::sync::Arc;
use std::time::{Duration, Instant};

use doze_containers_proto::control::Sleep;
use doze_fs::sim::SimFs;
use doze_runspec::net::NetworkRequest;
use doze_runspec::{ContainerRequest, NetworkMode};

use super::net::{on, up};
use crate::engine::{CreateSpec, Engine, Trigger};
use crate::state::{Phase, What};
use crate::testkit::{IMAGE, PATIENCE};

const USE: Trigger = Trigger::Connection { port: 80 };

fn network(engine: &Arc<Engine<SimFs>>, name: &str) -> NetworkMode {
    engine
        .network_create(NetworkRequest {
            name: name.into(),
            ..NetworkRequest::default()
        })
        .unwrap();
    NetworkMode::Named(name.into())
}

fn asleep(engine: &Engine<SimFs>, id: &str) -> bool {
    engine.inspect(id).unwrap().asleep
}

fn until(what: &str, done: impl Fn() -> bool) {
    let from = Instant::now();
    while !done() {
        assert!(from.elapsed() < PATIENCE, "never happened: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// A container on `networks`, the first of which it is created on.
fn spanning(engine: &Arc<Engine<SimFs>>, name: &str, networks: &[&str], sleep: Sleep) -> String {
    let request = ContainerRequest {
        network_mode: NetworkMode::Named(networks[0].into()),
        extra_networks: networks[1..].iter().map(|n| (*n).to_owned()).collect(),
        ..ContainerRequest::default()
    };
    let spec = CreateSpec {
        name: Some(name.into()),
        image: IMAGE.into(),
        request,
        sleep,
        ..CreateSpec::default()
    };
    // Lists and wakes are in the order things were made, by the millisecond.
    std::thread::sleep(std::time::Duration::from_millis(3));
    let id = engine.create(spec).unwrap().id;
    engine.start(&id).unwrap();
    id
}

#[test]
fn a_use_wakes_the_sleepers_on_its_networks_first_and_leaves_the_others() {
    let (_, _, engine) = up();
    let (_, _) = (network(&engine, "front"), network(&engine, "back"));
    let db = spanning(&engine, "db", &["back"], Sleep::After(3600));
    let app = spanning(&engine, "app", &["front", "back"], Sleep::After(3600));
    let web = spanning(&engine, "web", &["front"], Sleep::After(3600));
    let apart = on(
        &engine,
        "apart",
        NetworkMode::Bridge,
        "",
        Sleep::After(3600),
    );
    for id in [&db, &app, &web, &apart] {
        engine.sleep_now(id).unwrap();
    }
    let (_, live) = engine.subscribe(None);

    engine.rouse(&web, USE).unwrap();

    assert!([&db, &app, &web].iter().all(|id| !asleep(&engine, id)));
    assert!(asleep(&engine, &apart), "it shares no network with them");
    let woken: Vec<String> = live
        .try_iter()
        .filter_map(|h| match &h.what {
            What::Wake { container, .. } => container.clone(),
            _ => None,
        })
        .collect();
    assert_eq!(woken, [db, app, web], "what was made first is woken first");
}

#[test]
fn a_sleeper_is_not_put_to_sleep_beside_a_neighbour_that_never_sleeps() {
    let (_, _, engine) = up();
    let shop = network(&engine, "shop");
    let db = on(&engine, "db", shop.clone(), "", Sleep::After(1));
    let app = on(&engine, "app", shop, "", Sleep::Default);

    std::thread::sleep(Duration::from_millis(2500));
    assert!(!asleep(&engine, &db), "the app may ask for it at any time");
    assert!(!engine.lock().runtime[&db].frozen, "nor is it frozen");

    engine.stop(&app, Some(1)).unwrap();
    until("db sleeps once the app is gone", || asleep(&engine, &db));
}

#[test]
fn neighbours_that_all_have_a_rule_all_sleep_and_a_new_one_wakes_them() {
    let (_, _, engine) = up();
    let shop = network(&engine, "shop");
    let db = on(&engine, "db", shop.clone(), "", Sleep::After(1));
    let app = on(&engine, "app", shop.clone(), "", Sleep::After(2));

    until("both sleep", || {
        asleep(&engine, &db) && asleep(&engine, &app)
    });

    let job = on(&engine, "job", shop, "", Sleep::Default);
    assert!(!asleep(&engine, &db) && !asleep(&engine, &app));
    assert_eq!(engine.inspect(&job).unwrap().phase, Phase::Running);
}

#[test]
fn the_engines_own_commands_and_a_stacks_containers_are_left_alone() {
    let (_, _, engine) = up();
    let shop = network(&engine, "shop");
    let db = on(&engine, "db", shop.clone(), "", Sleep::After(3600));
    let app = on(&engine, "app", shop, "", Sleep::Default);
    engine.sleep_now(&db).unwrap();

    // A health probe or `docker top` runs a command of the engine's own.
    let _ = engine.capture(&app, vec!["true".into()], Duration::from_millis(100));
    assert!(asleep(&engine, &db));

    let mut record = engine.inspect(&db).unwrap();
    record
        .request
        .labels
        .insert(doze_containers_proto::labels::STACK.into(), "market".into());
    engine.lock().store.put_container(record, false).unwrap();
    engine.rouse(&app, USE).unwrap();
    assert!(asleep(&engine, &db), "its stack says when it wakes");
}

/// A sleeper holds no endpoint, so `docker network rm` let its network go; the next connection could not wake
/// it ("network shop not found"). `compose down` of one project while another's container sleeps on a shared
/// network is how it happens.
#[test]
fn a_network_is_not_removed_from_under_a_container_asleep_on_it() {
    let (_, _, engine) = up();
    let shop = network(&engine, "shop");
    let db = on(&engine, "db", shop, "", Sleep::After(3600));
    engine.sleep_now(&db).unwrap();

    let refused = engine.network_remove("shop").unwrap_err();
    assert_eq!(refused.code, doze_containers_proto::ErrorCode::Conflict);
    assert!(refused.message.contains("db"), "{}", refused.message);
    engine.rouse(&db, USE).unwrap();
    assert!(!asleep(&engine, &db), "it wakes on its network");

    engine.stop(&db, Some(1)).unwrap();
    engine.remove(&db, false, false).unwrap();
    engine.network_remove("shop").unwrap();
}
