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
use crate::testkit::{IMAGE, PATIENCE, World, joined};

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

/// `db` and `app` asleep on one network; `db`'s idle time is one second, `app` takes `secs` to end after its signal and is
/// asked to now, on a thread of its own.
fn app_ending(
    engine: &Arc<Engine<SimFs>>,
    world: &World,
    secs: i64,
) -> (String, String, std::thread::JoinHandle<()>) {
    let shop = network(engine, "shop");
    let db = on(engine, "db", shop, "", Sleep::After(1));
    let app = spanning(engine, "app", &["shop"], Sleep::After(3600));
    engine.sleep_now(&db).unwrap();
    let mut record = engine.inspect(&app).unwrap();
    record.request.stop_timeout = Some(secs);
    engine.lock().store.put_container(record, false).unwrap();
    world.state.lock().unwrap().stubborn.push(app.clone());
    let (sleeper, id) = (Arc::clone(engine), app.clone());
    let sleep = std::thread::spawn(move || drop(sleeper.sleep_now(&id).unwrap()));
    until("the app is asked to end", || {
        let state = world.state.lock().unwrap();
        state.signals.iter().any(|(id, _)| *id == app)
    });
    (db, app, sleep)
}

/// The app takes longer to end than the database's idle time. Woken first, the database was idle again, frozen, and then
/// stopped before the app that needs it ran.
#[test]
fn a_neighbour_with_a_short_idle_time_stays_up_until_the_use_that_woke_it_is_served() {
    let (_, world, engine) = up();
    let (db, app, sleep) = app_ending(&engine, &world, 4);
    let seen = Arc::new(std::sync::Mutex::new(None));
    let (look, to, id) = (Arc::clone(&engine), Arc::clone(&seen), db.clone());

    let from = Instant::now();
    let (user, of) = (Arc::clone(&engine), app.clone());
    let using = std::thread::spawn(move || user.rouse(&of, USE).unwrap());
    until("the database is woken first", || !asleep(&engine, &db));
    world.state.lock().unwrap().at_call = Some((
        "start",
        Box::new(move || {
            let frozen = look.lock().runtime[&id].frozen;
            *to.lock().unwrap() = Some((asleep(&look, &id), frozen));
        }),
    ));
    joined(using, "the use");
    joined(sleep, "the sleep");

    assert!(
        from.elapsed() > Duration::from_secs(2),
        "the app's end was waited for"
    );
    let seen = *seen.lock().unwrap();
    assert_eq!(
        seen,
        Some((false, false)),
        "(asleep, frozen) as the app started"
    );
    assert!(engine.lock().runtime.values().all(|r| r.wanted == 0));
    // And held by nothing after it: with the app gone it sleeps.
    world.state.lock().unwrap().stubborn.clear();
    engine.stop(&app, Some(1)).unwrap();
    until("the database sleeps by its rule again", || {
        asleep(&engine, &db)
    });
}

/// What a wake says it took is the wait of the one who came, its neighbours' wakes in it: "woke in 25 ms" was said of a
/// request that took ten seconds.
#[test]
fn the_wake_of_the_container_that_was_used_says_the_whole_wait() {
    let (_, world, engine) = up();
    let shop = network(&engine, "shop");
    let db = on(&engine, "db", shop.clone(), "", Sleep::After(3600));
    let web = on(&engine, "web", shop, "", Sleep::After(3600));
    engine.sleep_now(&web).unwrap();
    engine.sleep_now(&db).unwrap();
    world.state.lock().unwrap().at_call = Some((
        "start",
        Box::new(|| std::thread::sleep(Duration::from_millis(300))),
    ));

    engine.rouse(&web, USE).unwrap();

    let took = |id: &str| engine.inspect(id).unwrap().last_wake.unwrap().took_ms;
    assert!(took(&db) >= 300, "{}", took(&db));
    assert!(took(&web) >= took(&db), "{} of {}", took(&web), took(&db));
}

/// A container the rule was about to stop when a neighbour was used is not stopped, and is not left frozen either.
#[test]
fn a_neighbour_that_was_about_to_be_stopped_is_left_up_and_thawed() {
    use crate::engine::sleep::Asked;
    let (_, world, engine) = up();
    let shop = network(&engine, "shop");
    let db = on(&engine, "db", shop.clone(), "", Sleep::After(3600));
    let web = on(&engine, "web", shop, "", Sleep::After(3600));
    crate::testkit::doze(&engine, &db);
    let agent = engine.lock().agent.clone().unwrap();
    // As its timer does: the policy has said stop, under the container's lock, and the agent is asked what it holds.
    let lock = engine.container_lock(&db);
    let one = lock.lock().unwrap();
    {
        let mut inner = engine.lock();
        let service = inner
            .runtime
            .get_mut(&db)
            .unwrap()
            .service
            .as_mut()
            .unwrap();
        let at = service.deadline().unwrap();
        assert!(service.tick(at).is_some());
    }
    let user = Arc::clone(&engine);
    let using = std::thread::spawn(move || user.rouse(&web, USE).unwrap());
    until("the use wants it", || engine.lock().runtime[&db].wanted > 0);
    let refused = engine
        .put_to_sleep(&db, &agent, Asked::IfUnused)
        .unwrap_err();
    assert_eq!(refused.code, doze_containers_proto::ErrorCode::InUse);
    drop(one);
    joined(using, "the use");

    assert!(!asleep(&engine, &db));
    assert!(!engine.lock().runtime[&db].frozen, "it is thawed");
    assert_eq!(
        super::net::calls(&world, "start"),
        2,
        "nothing was started again"
    );
}

/// A program that also listens on a port the kernel chose (a worker's, a debugger's) has another one after its wake. Its
/// neighbours waited ten seconds for the old one.
#[test]
fn a_port_the_kernel_chose_is_not_waited_for_as_the_others_are() {
    let (_, world, engine) = up();
    let shop = network(&engine, "shop");
    let db = on(&engine, "db", shop.clone(), "", Sleep::After(3600));
    let web = on(&engine, "web", shop, "", Sleep::After(3600));
    let listens = |ports: &[u16]| {
        let mut state = world.state.lock().unwrap();
        state.listening = Some(Vec::new());
        state.listening_of.insert(db.clone(), ports.to_vec());
    };
    let wake = |before: &[u16], after: &[u16]| {
        listens(before);
        let agent = engine.lock().agent.clone().unwrap();
        engine.look_listening(&*agent, std::slice::from_ref(&db), true);
        engine.sleep_now(&web).unwrap();
        engine.sleep_now(&db).unwrap();
        listens(after);
        let from = Instant::now();
        engine.rouse(&web, USE).unwrap();
        from.elapsed()
    };
    let same = wake(&[5432, 41_873], &[5432, 41_873]);
    assert!(same < Duration::from_millis(900), "all there: {same:?}");
    let other = wake(&[5432, 41_873], &[5432, 50_222]);
    assert!(other < Duration::from_secs(5), "{other:?}");
}
