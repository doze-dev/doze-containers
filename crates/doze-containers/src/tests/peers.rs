//! Containers that share a network of their own sleep and wake together (`engine/peers.rs`): a sleeper has no name
//! for a neighbour to reach it by.

use std::sync::Arc;
use std::time::{Duration, Instant};

use doze_containers_proto::control::Sleep;
use doze_fs::sim::SimFs;
use doze_runspec::net::NetworkRequest;
use doze_runspec::{ContainerRequest, NetworkMode};

use super::net::up;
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

/// Labels a container as the service of a Compose project that depends on others.
fn compose(engine: &Engine<SimFs>, id: &str, service: &str, needs: &str) {
    let mut record = engine.inspect(id).unwrap();
    for (name, value) in [
        ("project", "shop"),
        ("service", service),
        ("depends_on", needs),
    ] {
        let name = format!("com.docker.compose.{name}");
        record.request.labels.insert(name, value.into());
    }
    engine.lock().store.put_container(record, false).unwrap();
}

/// `id` listens on these ports from now on, for whoever asks the agent.
fn listens(world: &World, id: &str, ports: &[u16]) {
    let mut state = world.state.lock().unwrap();
    state.listening = Some(Vec::new());
    state.listening_of.insert(id.to_owned(), ports.to_vec());
}

/// `id` listens on these ports, and the engine has seen it.
fn is_heard(engine: &Arc<Engine<SimFs>>, world: &World, id: &str, ports: &[u16]) {
    listens(world, id, ports);
    let agent = engine.lock().agent.clone().unwrap();
    engine.look_listening(&*agent, &[id.to_owned()], true);
}

/// Lists and wakes are in the order things were made, by the millisecond.
fn on(
    engine: &Arc<Engine<SimFs>>,
    name: &str,
    mode: NetworkMode,
    ports: &str,
    sleep: Sleep,
) -> String {
    std::thread::sleep(Duration::from_millis(3));
    super::net::on(engine, name, mode, ports, sleep)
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
    std::thread::sleep(Duration::from_millis(3));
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

    // A second use that comes meanwhile waits for the first to have done, and not a second of its own.
    engine.sleep_now(&web).unwrap();
    listens(&[5432, 41_873]);
    let agent = engine.lock().agent.clone().unwrap();
    engine.look_listening(&*agent, std::slice::from_ref(&db), true);
    engine.sleep_now(&db).unwrap();
    listens(&[5432, 50_222]);
    let (user, of) = (Arc::clone(&engine), web.clone());
    let first = std::thread::spawn(move || user.rouse(&of, USE).unwrap());
    until("the database runs", || !asleep(&engine, &db));
    std::thread::sleep(Duration::from_millis(700));
    let from = Instant::now();
    engine.rouse(&web, USE).unwrap();
    let second = from.elapsed();
    joined(first, "the first use");
    assert!(second < Duration::from_millis(800), "{second:?}");
}

/// The containers in the order their processes were started.
fn starts(world: &World) -> Vec<String> {
    world.state.lock().unwrap().started.clone()
}

/// The API asks its database once as it starts, and ends if it is not there. A use of the database woke the API first,
/// for the database was the one used.
#[test]
fn what_needs_the_used_container_is_woken_after_it_and_not_waited_for() {
    let (_, world, engine) = up();
    let shop = network(&engine, "shop");
    let cache = on(&engine, "cache", shop.clone(), "", Sleep::After(3600));
    let db = on(&engine, "db", shop.clone(), "", Sleep::After(3600));
    let api = on(&engine, "api", shop.clone(), "", Sleep::After(3600));
    let web = on(&engine, "web", shop, "", Sleep::After(3600));
    compose(&engine, &cache, "cache", "");
    compose(&engine, &db, "db", "");
    compose(&engine, &api, "api", "db:service_healthy:false");
    // It uses the database through the API.
    compose(&engine, &web, "web", "api:service_started:false");
    for id in [&web, &api, &db, &cache] {
        engine.sleep_now(id).unwrap();
    }
    world.state.lock().unwrap().started.clear();
    engine.rouse(&db, USE).unwrap();
    assert!(!asleep(&engine, &cache) && !asleep(&engine, &db));
    until("the others are woken too", || !asleep(&engine, &web));
    assert_eq!(starts(&world), [cache, db, api, web]);
    until("nothing is kept up for it", || {
        engine.lock().runtime.values().all(|r| r.wanted == 0)
    });
}

/// Made anew alone, a database is younger than the API that depends on it. Compose's label says which comes first.
#[test]
fn a_service_made_anew_is_still_woken_before_those_that_depend_on_it() {
    let (_, world, engine) = up();
    let shop = network(&engine, "shop");
    let compose = |id: &str, service: &str, needs: &str| compose(&engine, id, service, needs);
    let web = on(&engine, "web", shop.clone(), "", Sleep::After(3600));
    let api = on(&engine, "api", shop.clone(), "", Sleep::After(3600));
    let db = on(&engine, "db", shop, "", Sleep::After(3600));
    compose(&web, "web", "api:service_started:false");
    compose(
        &api,
        "api",
        "mail:service_started:false,db:service_healthy:true",
    );
    compose(&db, "db", "");
    for id in [&web, &api, &db] {
        engine.sleep_now(id).unwrap();
    }
    world.state.lock().unwrap().started.clear();
    engine.rouse(&web, USE).unwrap();
    assert_eq!(starts(&world), [db, api, web]);
}

fn checked(engine: &Arc<Engine<SimFs>>, name: &str) -> String {
    let request = ContainerRequest {
        network_mode: network(engine, "shop"),
        healthcheck: Some(doze_runspec::HealthOverride {
            test: vec!["CMD".into(), "pg_isready".into()],
            ..doze_runspec::HealthOverride::default()
        }),
        ..ContainerRequest::default()
    };
    let spec = CreateSpec {
        name: Some(name.into()),
        image: IMAGE.into(),
        request,
        sleep: Sleep::After(3600),
        ..CreateSpec::default()
    };
    let id = engine.create(spec).unwrap().id;
    engine.start(&id).unwrap();
    id
}

/// Postgres listens before it answers ("the database system is starting up"), and its health check knows. The API that
/// was woken once it listened asked, was refused, and ended.
#[test]
fn a_neighbour_with_a_health_check_is_waited_for_until_it_passes() {
    let (_, world, engine) = up();
    let db = checked(&engine, "db");
    let shop = NetworkMode::Named("shop".into());
    let api = on(&engine, "api", shop, "", Sleep::After(3600));
    let wake = |ends: &[(i32, &'static str)]| {
        engine.sleep_now(&api).unwrap();
        engine.sleep_now(&db).unwrap();
        let before = super::net::calls(&world, "exec");
        world.state.lock().unwrap().exec_ends = ends.iter().copied().collect();
        let from = Instant::now();
        engine.rouse(&api, USE).unwrap();
        (super::net::calls(&world, "exec") - before, from.elapsed())
    };
    let (asked, _) = wake(&[(2, "rejecting connections"), (2, ""), (0, "accepting")]);
    assert_eq!(asked, 3, "until it passes");
    // It has never passed under the engine's eyes: it may be broken, and is not waited for as one that has.
    let (_, took) = wake(&[(1, "pg_isready: not found")]);
    assert!(took < Duration::from_secs(5), "{took:?}");
}

/// The first use has woken the database and waits for it; a second one, of the API itself, found the database running
/// and started the API beside a database that did not listen yet.
#[test]
fn a_second_use_waits_for_a_neighbour_the_first_has_only_just_woken() {
    let (_, world, engine) = up();
    let shop = network(&engine, "shop");
    let db = on(&engine, "db", shop.clone(), "", Sleep::After(3600));
    let api = on(&engine, "api", shop.clone(), "", Sleep::After(3600));
    let web = on(&engine, "web", shop, "", Sleep::After(3600));
    let listens = |ports: &[u16]| {
        let mut state = world.state.lock().unwrap();
        state.listening = Some(Vec::new());
        state.listening_of.insert(db.clone(), ports.to_vec());
    };
    listens(&[5432]);
    let agent = engine.lock().agent.clone().unwrap();
    engine.look_listening(&*agent, std::slice::from_ref(&db), true);
    for id in [&web, &api, &db] {
        engine.sleep_now(id).unwrap();
    }
    listens(&[]);
    let uses = |id: &str| {
        let (user, id) = (Arc::clone(&engine), id.to_owned());
        std::thread::spawn(move || user.rouse(&id, USE).unwrap())
    };
    let first = uses(&web);
    until("the database runs", || !asleep(&engine, &db));
    let second = uses(&api);
    std::thread::sleep(Duration::from_millis(300));
    assert!(
        asleep(&engine, &api),
        "it would ask a database that is not there"
    );
    listens(&[5432]);
    joined(first, "the first use");
    joined(second, "the second");
}

/// Age says nothing sure: a database may be younger than the web server that uses it (made anew, or by hand). With no label
/// that says it does not matter, a neighbour is up before the use is served.
#[test]
fn a_younger_neighbour_without_labels_is_woken_before_the_use_is_served() {
    let (_, world, engine) = up();
    let shop = network(&engine, "shop");
    let web = on(&engine, "web", shop.clone(), "", Sleep::After(3600));
    let db = on(&engine, "db", shop, "", Sleep::After(3600));
    engine.sleep_now(&web).unwrap();
    engine.sleep_now(&db).unwrap();
    world.state.lock().unwrap().started.clear();
    engine.rouse(&web, USE).unwrap();
    assert!(!asleep(&engine, &db));
    assert_eq!(starts(&world), [db, web]);
}

/// `db`, and `api` that depends on it. The database was used and runs again; it does not listen yet, so the API is still
/// to be woken.
fn api_waits_for_its_turn(world: &World, engine: &Arc<Engine<SimFs>>) -> (String, String) {
    let shop = network(engine, "shop");
    let db = on(engine, "db", shop.clone(), "", Sleep::After(3600));
    let api = on(engine, "api", shop, "", Sleep::After(3600));
    compose(engine, &db, "db", "");
    compose(engine, &api, "api", "db:service_started:false");
    is_heard(engine, world, &db, &[5432]);
    engine.sleep_now(&api).unwrap();
    engine.sleep_now(&db).unwrap();
    listens(world, &db, &[]);
    engine.rouse(&db, USE).unwrap();
    std::thread::sleep(Duration::from_millis(200));
    assert!(asleep(engine, &api), "its database does not listen yet");
    (db, api)
}

fn nothing_is_kept(engine: &Engine<SimFs>) {
    until("the wake is over", || {
        engine.lock().runtime.values().all(|r| r.wanted == 0)
    });
}

#[test]
fn what_needs_a_container_that_was_stopped_meanwhile_is_not_woken() {
    let (_, world, engine) = up();
    let (db, api) = api_waits_for_its_turn(&world, &engine);
    engine.stop(&db, Some(1)).unwrap();
    nothing_is_kept(&engine);
    assert!(asleep(&engine, &api));
}

/// Stopped and started again, it is another run, whose start wakes its neighbours itself.
#[test]
fn a_start_wakes_what_an_older_use_no_longer_does() {
    let (_, world, engine) = up();
    let (db, api) = api_waits_for_its_turn(&world, &engine);
    engine.stop(&db, Some(1)).unwrap();
    listens(&world, &db, &[5432]);
    engine.start(&db).unwrap();
    until("the API is woken", || !asleep(&engine, &api));
    nothing_is_kept(&engine);
    assert_eq!(engine.inspect(&api).unwrap().wakes, 1);
}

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

/// The first use's wait ended with the run it was for, and the one that is up now was taken for being waited for already:
/// each later use waited ten seconds for nobody.
#[test]
fn a_neighbour_started_again_while_it_was_waited_for_is_waited_for_anew() {
    let (_, world, engine) = up();
    let shop = network(&engine, "shop");
    let db = on(&engine, "db", shop.clone(), "", Sleep::After(3600));
    let web = on(&engine, "web", shop, "", Sleep::After(3600));
    is_heard(&engine, &world, &db, &[5432]);
    engine.sleep_now(&web).unwrap();
    engine.sleep_now(&db).unwrap();
    listens(&world, &db, &[]);
    let (user, of) = (Arc::clone(&engine), web.clone());
    let first = std::thread::spawn(move || user.rouse(&of, USE).unwrap());
    until("the database runs", || !asleep(&engine, &db));
    std::thread::sleep(Duration::from_millis(100));
    engine.restart(&db, Some(1)).unwrap();
    listens(&world, &db, &[5432]);
    joined(first, "the first use");
    for use_ in 0..3 {
        let from = Instant::now();
        engine.rouse(&web, USE).unwrap();
        assert!(from.elapsed() < Duration::from_secs(1), "use {use_}");
    }
}

/// What a container was before its sleep is of no use once its wake is over, and was kept for whoever no container came
/// after: every connection to it went the long way, and a neighbour's use much later waited for ports of long ago.
#[test]
fn what_a_container_was_is_forgotten_once_its_wake_is_over() {
    let (_, world, engine) = up();
    let shop = network(&engine, "shop");
    let db = on(&engine, "db", shop.clone(), "", Sleep::After(3600));
    let web = on(&engine, "web", shop, "", Sleep::After(3600));
    let alone = on(
        &engine,
        "alone",
        NetworkMode::Bridge,
        "",
        Sleep::After(3600),
    );
    for id in [&db, &web, &alone] {
        is_heard(&engine, &world, id, &[80]);
        engine.sleep_now(id).unwrap();
        assert!(engine.lock().runtime[id].returning.is_some());
    }
    engine.rouse(&web, USE).unwrap();
    engine.rouse(&alone, USE).unwrap();
    nothing_is_kept(&engine);
    let inner = engine.lock();
    for id in [&db, &web, &alone] {
        assert!(inner.runtime[id].returning.is_none());
    }
}

/// Nobody here saw it before its sleep. The ports it declares say where to look, and as they may never have been listened
/// on they are waited for for a moment only.
#[test]
fn a_sleeper_from_before_this_daemon_is_waited_for_on_the_ports_it_declares() {
    let (_, world, engine) = up();
    let shop = network(&engine, "shop");
    let port = super::ports::free_port();
    let ports = format!("127.0.0.1:{port}:5432");
    let db = on(&engine, "db", shop.clone(), &ports, Sleep::After(3600));
    let web = on(&engine, "web", shop, "", Sleep::After(3600));
    let wake = |after: Option<Duration>| {
        engine.sleep_now(&web).unwrap();
        engine.sleep_now(&db).unwrap();
        engine.lock().runtime.get_mut(&db).unwrap().returning = None;
        listens(&world, &db, &[]);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                until("the database runs", || !asleep(&engine, &db));
                std::thread::sleep(after.unwrap_or_default());
                listens(&world, &db, if after.is_some() { &[5432] } else { &[] });
            });
            let from = Instant::now();
            engine.rouse(&web, USE).unwrap();
            from.elapsed()
        })
    };
    let back = wake(Some(Duration::from_millis(300)));
    assert!(back >= Duration::from_millis(300), "{back:?}");
    let never = wake(None);
    assert!(never >= Duration::from_secs(1), "{never:?}");
    assert!(never < Duration::from_secs(5), "{never:?}");
}

/// The check a wake runs again and again met the container's own at its time, which was taken for one that did not end: a
/// failure on the record of a database that was well.
#[test]
fn a_health_check_that_meets_the_same_one_being_run_is_put_off() {
    let (_, world, engine) = up();
    let db = checked(&engine, "db");
    let argv = engine.health_of(&db).unwrap().config().argv.clone();
    let generation = engine.lock().runtime[&db].generation;
    world.state.lock().unwrap().exec_ends.clear();
    let running = |patience: Duration| {
        let (engine, db, argv) = (Arc::clone(&engine), db.clone(), argv.clone());
        std::thread::spawn(move || engine.probed(&db, generation, &argv, patience))
    };
    let first = running(Duration::from_secs(2));
    until("it runs", || {
        let inner = engine.lock();
        inner.execs.values().any(|e| e.probes(&db, &argv))
    });
    engine.probe(&db, generation);
    let health = engine.health_of(&db).unwrap();
    assert_eq!((health.failing_streak(), health.log().len()), (0, 0));
    let _ = first.join().unwrap();
}
