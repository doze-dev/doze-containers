//! The engine is stopped while a use is on its way (`engine/rouse.rs`'s `Came`): what came before wakes nothing after it,
//! or the VM would boot again a moment after it was stopped.

use std::sync::Arc;
use std::time::Duration;

use doze_containers_proto::control::{Exec, Sleep};
use doze_fs::sim::SimFs;

use super::net::up;
use super::peers::{
    USE, api_waits_for_its_turn, asleep, is_heard, listens, network, nothing_is_kept, on, until,
};
use crate::engine::Engine;
use crate::state::Phase;
use crate::testkit::{PATIENCE, World, joined};

/// The VM was booted again for it, a moment after the engine had stopped it.
#[test]
fn nothing_is_woken_after_the_engine_was_stopped() {
    let (_, world, engine) = up();
    let (_, api) = api_waits_for_its_turn(&world, &engine);
    let stopped = engine.stop_engine().unwrap().vm;
    nothing_is_kept(&engine);
    assert!(asleep(&engine, &api));
    assert_eq!(engine.engine_view().vm, stopped);
}

/// Its database listens while the engine is stopping it, and still runs then: the API's turn has come, but for the stop.
#[test]
fn nothing_is_woken_while_the_engine_stops() {
    let (_, world, engine) = up();
    let (db, api) = api_waits_for_its_turn(&world, &engine);
    let (guest, id) = (Arc::clone(&world), db.clone());
    world.state.lock().unwrap().at_call = Some((
        "signal",
        Box::new(move || {
            listens(&guest, &id, &[5432]);
            std::thread::sleep(Duration::from_millis(500));
        }),
    ));
    let stopped = engine.stop_engine().unwrap().vm;
    nothing_is_kept(&engine);
    assert!(asleep(&engine, &api));
    assert_eq!(engine.inspect(&api).unwrap().wakes, 0);
    assert_eq!(engine.engine_view().vm, stopped);
}

/// It is stopped while the API's start is under way: too late to call that off, so it is waited for and stopped too.
#[test]
fn a_wake_under_way_when_the_engine_is_stopped_is_stopped_with_the_rest() {
    let (_, world, engine) = up();
    let (db, api) = api_waits_for_its_turn(&world, &engine);
    let (told, begun) = std::sync::mpsc::channel();
    world.state.lock().unwrap().at_call = Some((
        "start",
        Box::new(move || {
            told.send(()).unwrap();
            std::thread::sleep(Duration::from_millis(500));
        }),
    ));
    listens(&world, &db, &[5432]);
    begun.recv_timeout(PATIENCE).unwrap();
    let stopped = engine.stop_engine().unwrap().vm;
    nothing_is_kept(&engine);
    assert_eq!(engine.engine_view().vm, stopped);
    assert_eq!(engine.inspect(&api).unwrap().phase, Phase::Exited);
}

/// `web` is about to be used: it then waits for its database, which runs and does not listen, and next for the cache.
fn web_waits_for_its_database(world: &World, engine: &Arc<Engine<SimFs>>, ports: &str) -> String {
    let shop = network(engine, "shop");
    let db = on(engine, "db", shop.clone(), "", Sleep::After(3600));
    let cache = on(engine, "cache", shop.clone(), "", Sleep::After(3600));
    let web = on(engine, "web", shop, ports, Sleep::After(3600));
    is_heard(engine, world, &db, &[5432]);
    for id in [&web, &cache, &db] {
        engine.sleep_now(id).unwrap();
    }
    listens(world, &db, &[]);
    web
}

/// The use came before the engine was asked to stop. What it was for was woken after that, and the VM booted for it.
#[test]
fn a_use_that_was_waiting_when_the_engine_stopped_is_refused() {
    let (_, world, engine) = up();
    let web = web_waits_for_its_database(&world, &engine, "");
    type Use = fn(&Arc<Engine<SimFs>>, &str) -> bool;
    let uses: [Use; 2] = [
        |engine, web| engine.rouse(web, USE).is_err(),
        |engine, web| {
            let exec = Exec {
                container: web.into(),
                argv: vec!["true".into()],
                env: Vec::new(),
                user: None,
                working_dir: None,
                tty: false,
            };
            engine.exec_create(exec).is_err()
        },
    ];
    let uses = uses.map(|use_| {
        let (user, of) = (Arc::clone(&engine), web.clone());
        std::thread::spawn(move || use_(&user, &of))
    });
    until("both wait", || {
        engine
            .lock()
            .runtime
            .get(&web)
            .is_some_and(|r| r.wanted == 2)
    });
    std::thread::sleep(Duration::from_millis(100));
    let stopped = engine.stop_engine().unwrap().vm;
    for use_ in uses {
        assert!(joined(use_, "a use"), "it is refused");
    }
    nothing_is_kept(&engine);
    assert!(asleep(&engine, &web) && asleep(&engine, "cache"));
    assert_eq!(engine.engine_view().vm, stopped);
    // A new use is another matter.
    engine.rouse(&web, USE).unwrap();
    assert!(!asleep(&engine, &web));
}

/// A connection asks twice when its wake takes long, and the second time was a use of its own.
#[test]
fn a_connection_that_was_waiting_when_the_engine_stopped_wakes_nothing() {
    let (_, world, engine) = up();
    let port = super::ports::free_port();
    let web = web_waits_for_its_database(&world, &engine, &format!("127.0.0.1:{port}:80"));
    let _client = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    until("it waits", || {
        engine
            .lock()
            .runtime
            .get(&web)
            .is_some_and(|r| r.wanted > 0)
    });
    std::thread::sleep(Duration::from_millis(100));
    let stopped = engine.stop_engine().unwrap().vm;
    nothing_is_kept(&engine);
    std::thread::sleep(Duration::from_millis(500));
    nothing_is_kept(&engine);
    assert!(asleep(&engine, &web));
    assert_eq!(engine.engine_view().vm, stopped);
}

/// Its own container runs, and only the neighbours sleep: the engine stopped it too, and what the use would have done next
/// is ask for the agent, which boots the VM.
#[test]
fn a_use_of_a_container_the_engine_has_stopped_since_is_refused() {
    let (_, world, engine) = up();
    let web = web_waits_for_its_database(&world, &engine, "");
    engine.rouse_alone(&web, USE, engine.came()).unwrap();
    let (user, of) = (Arc::clone(&engine), web.clone());
    let use_ = std::thread::spawn(move || user.rouse(&of, USE).is_err());
    until("it waits", || {
        engine
            .lock()
            .runtime
            .get(&web)
            .is_some_and(|r| r.wanted > 0)
    });
    engine.stop_engine().unwrap();
    assert!(joined(use_, "the use"), "it is refused");
}

/// It stops first, which takes its time: the start after that is still what was asked for before the engine's stop.
#[test]
fn a_restart_that_was_under_way_when_the_engine_stopped_is_refused() {
    let (_, world, engine) = up();
    let shop = network(&engine, "shop");
    let web = on(&engine, "web", shop, "", Sleep::After(3600));
    world.state.lock().unwrap().stubborn.push(web.clone());
    let (user, of) = (Arc::clone(&engine), web.clone());
    let restart = std::thread::spawn(move || user.restart(&of, Some(1)).is_err());
    until("it is asked to end", || {
        !world.state.lock().unwrap().signals.is_empty()
    });
    engine.stop_engine().unwrap();
    assert!(joined(restart, "the restart"), "it is refused");
    assert_eq!(engine.inspect(&web).unwrap().phase, Phase::Exited);
}

/// The start of a container that did not run is under way when the engine is asked to stop: nothing said that it was to be
/// stopped, the VM was still in use, and the engine's stop failed.
#[test]
fn a_start_under_way_when_the_engine_is_stopped_is_stopped_with_the_rest() {
    let (_, world, engine) = up();
    let shop = network(&engine, "shop");
    let web = on(&engine, "web", shop, "", Sleep::After(3600));
    engine.stop(&web, Some(1)).unwrap();
    let (told, begun) = std::sync::mpsc::channel();
    world.state.lock().unwrap().at_call = Some((
        "start",
        Box::new(move || {
            told.send(()).unwrap();
            std::thread::sleep(Duration::from_millis(500));
        }),
    ));
    let (user, of) = (Arc::clone(&engine), web.clone());
    let start = std::thread::spawn(move || user.start(&of).map(drop));
    begun.recv_timeout(PATIENCE).unwrap();
    let stopped = engine.stop_engine().unwrap().vm;
    joined(start, "the start").unwrap();
    assert_eq!(engine.inspect(&web).unwrap().phase, Phase::Exited);
    assert_eq!(engine.engine_view().vm, stopped);
}

/// A start is a use too; one of a container that is not asleep.
#[test]
fn a_start_that_was_waiting_when_the_engine_stopped_is_refused() {
    let (_, world, engine) = up();
    let web = web_waits_for_its_database(&world, &engine, "");
    engine.stop(&web, Some(1)).unwrap();
    let (user, of) = (Arc::clone(&engine), web.clone());
    let start = std::thread::spawn(move || user.start(&of).is_err());
    until("it waits", || {
        engine
            .lock()
            .runtime
            .get(&web)
            .is_some_and(|r| r.wanted > 0)
    });
    std::thread::sleep(Duration::from_millis(100));
    let stopped = engine.stop_engine().unwrap().vm;
    assert!(joined(start, "the start"), "it is refused");
    assert_eq!(engine.inspect(&web).unwrap().phase, Phase::Exited);
    assert_eq!(engine.engine_view().vm, stopped);
}
