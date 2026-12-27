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

pub(super) const USE: Trigger = Trigger::Connection { port: 80 };

pub(super) fn network(engine: &Arc<Engine<SimFs>>, name: &str) -> NetworkMode {
    engine
        .network_create(NetworkRequest {
            name: name.into(),
            ..NetworkRequest::default()
        })
        .unwrap();
    NetworkMode::Named(name.into())
}

pub(super) fn asleep(engine: &Engine<SimFs>, id: &str) -> bool {
    engine.inspect(id).unwrap().asleep
}

pub(super) fn until(what: &str, done: impl Fn() -> bool) {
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
pub(super) fn listens(world: &World, id: &str, ports: &[u16]) {
    let mut state = world.state.lock().unwrap();
    state.listening = Some(Vec::new());
    state.listening_of.insert(id.to_owned(), ports.to_vec());
}

/// `id` listens on these ports, and the engine has seen it.
pub(super) fn is_heard(engine: &Arc<Engine<SimFs>>, world: &World, id: &str, ports: &[u16]) {
    listens(world, id, ports);
    let agent = engine.lock().agent.clone().unwrap();
    engine.look_listening(&*agent, &[id.to_owned()], true);
}

/// Lists and wakes are in the order things were made, by the millisecond.
pub(super) fn on(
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
    // The last of the wake is done on a thread of its own, which lets the group go.
    until("the group is let go", || {
        engine.lock().runtime.values().all(|r| r.wanted == 0)
    });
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
pub(super) fn api_waits_for_its_turn(
    world: &World,
    engine: &Arc<Engine<SimFs>>,
) -> (String, String) {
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

pub(super) fn nothing_is_kept(engine: &Engine<SimFs>) {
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

/// `name`, on the network `shop`, with a health check that passed.
fn healthy(world: &World, engine: &Arc<Engine<SimFs>>, name: &str) -> String {
    let id = checked(engine, name);
    let generation = engine.lock().runtime[&id].generation;
    world.state.lock().unwrap().exec_ends = [(0, "")].into();
    engine.probe(&id, generation);
    let status = engine.health_of(&id).unwrap().status();
    assert_eq!(status, doze_runspec::HealthStatus::Healthy);
    id
}

/// All of them are put to sleep, and no health check passes from then on.
fn sleep_and_ail(world: &World, engine: &Arc<Engine<SimFs>>, ids: &[&String]) {
    for id in ids {
        engine.sleep_now(id).unwrap();
    }
    world.state.lock().unwrap().exec_ends = [(1, "not yet")].into();
}

fn took(use_: impl FnOnce()) -> Duration {
    let from = Instant::now();
    use_();
    from.elapsed()
}

/// An API whose check asks the database, and no labels: the database was used, and the use waited ten seconds for a check
/// that could not pass before it was served.
#[test]
fn a_health_check_nobody_says_is_needed_does_not_hold_up_a_use_for_long() {
    let (_, world, engine) = up();
    let api = healthy(&world, &engine, "api");
    let shop = NetworkMode::Named("shop".into());
    let db = on(&engine, "db", shop, "", Sleep::After(3600));
    sleep_and_ail(&world, &engine, &[&db, &api]);
    let first = took(|| engine.rouse(&db, USE).unwrap());
    assert!(first < Duration::from_secs(3), "{first:?}");
    assert!(!asleep(&engine, &api));
    let second = took(|| engine.rouse(&db, USE).unwrap());
    assert!(second < Duration::from_millis(500), "{second:?}");
}

/// The same check, needed by one of two uses: the one that does not need it goes on after a moment, the other waits on,
/// whichever comes first.
#[test]
fn a_use_that_needs_a_health_check_waits_for_it_beside_one_that_does_not() {
    for needs_it_first in [false, true] {
        let (_, world, engine) = up();
        let db = healthy(&world, &engine, "db");
        let shop = || NetworkMode::Named("shop".into());
        let mail = on(&engine, "mail", shop(), "", Sleep::After(3600));
        let cache = on(&engine, "cache", shop(), "", Sleep::After(3600));
        let api = on(&engine, "api", shop(), "", Sleep::After(3600));
        compose(&engine, &db, "db", "");
        compose(&engine, &cache, "cache", "db:service_healthy:false");
        // Through another.
        compose(&engine, &api, "api", "cache:service_started:false");
        // The API is up: were it to be woken as well, the database would be waited for on its behalf.
        sleep_and_ail(&world, &engine, &[&mail, &db]);
        let using = |id: &String| {
            let (engine, id) = (Arc::clone(&engine), id.clone());
            std::thread::spawn(move || took(|| engine.rouse(&id, USE).unwrap()))
        };
        let (first, second) = if needs_it_first {
            (&api, &mail)
        } else {
            (&mail, &api)
        };
        let first = using(first);
        until("the database runs", || !asleep(&engine, &db));
        let second = using(second);
        let (needs, other) = if needs_it_first {
            (first, second)
        } else {
            (second, first)
        };
        let other = joined(other, "the use that does not need it");
        assert!(other < Duration::from_secs(5), "{other:?}");
        std::thread::sleep(Duration::from_secs(1));
        assert!(!needs.is_finished(), "its database is not healthy yet");
        world.state.lock().unwrap().exec_ends = [(0, "")].into();
        let needs = joined(needs, "the use that needs it");
        assert!(needs < Duration::from_secs(9), "{needs:?}");
    }
}

/// The database is used directly, and does not need the cache: the use is not held up by it. The API needs both, and is
/// woken once both are back.
#[test]
fn what_is_woken_after_the_use_has_all_it_needs() {
    let (_, world, engine) = up();
    let cache = healthy(&world, &engine, "cache");
    let shop = || NetworkMode::Named("shop".into());
    let db = on(&engine, "db", shop(), "", Sleep::After(3600));
    let api = on(&engine, "api", shop(), "", Sleep::After(3600));
    compose(&engine, &cache, "cache", "");
    compose(&engine, &db, "db", "");
    let needs = "db:service_started:false,cache:service_healthy:false";
    compose(&engine, &api, "api", needs);
    sleep_and_ail(&world, &engine, &[&api, &db, &cache]);
    let used = took(|| engine.rouse(&db, USE).unwrap());
    assert!(used < Duration::from_secs(3), "{used:?}");
    std::thread::sleep(Duration::from_secs(1));
    assert!(asleep(&engine, &api), "its cache is not healthy yet");
    world.state.lock().unwrap().exec_ends = [(0, "")].into();
    until("the API is woken", || !asleep(&engine, &api));
}

/// Mail is used, which needs nothing by its labels. The API does need the database, and is not woken beside one that is not
/// healthy yet; and mail may need the API without saying so, so it is there when the use is served.
#[test]
fn what_another_neighbour_needs_is_waited_for_in_full() {
    let (_, world, engine) = up();
    let db = healthy(&world, &engine, "db");
    let shop = || NetworkMode::Named("shop".into());
    let api = on(&engine, "api", shop(), "", Sleep::After(3600));
    let mail = on(&engine, "mail", shop(), "", Sleep::After(3600));
    compose(&engine, &db, "db", "");
    compose(&engine, &api, "api", "db:service_healthy:false");
    sleep_and_ail(&world, &engine, &[&api, &mail, &db]);
    let (user, of) = (Arc::clone(&engine), mail.clone());
    let use_ = std::thread::spawn(move || user.rouse(&of, USE).unwrap());
    std::thread::sleep(Duration::from_millis(1500));
    assert!(asleep(&engine, &api), "its database is not healthy yet");
    assert!(!use_.is_finished(), "the API is not there yet");
    world.state.lock().unwrap().exec_ends = [(0, "")].into();
    joined(use_, "the use");
    assert!(!asleep(&engine, &api));
}

/// The database is put to sleep by hand while a use waits for it: what it was is noted for its next wake, and the wait for
/// the last one took that away as it ended.
#[test]
fn what_a_container_was_is_kept_if_it_is_put_to_sleep_while_it_is_waited_for() {
    let (_, world, engine) = up();
    let shop = network(&engine, "shop");
    let db = on(&engine, "db", shop.clone(), "", Sleep::After(3600));
    let web = on(&engine, "web", shop, "", Sleep::After(3600));
    is_heard(&engine, &world, &db, &[5432]);
    engine.sleep_now(&web).unwrap();
    engine.sleep_now(&db).unwrap();
    listens(&world, &db, &[]);
    let (user, of) = (Arc::clone(&engine), web.clone());
    let use_ = std::thread::spawn(move || user.rouse(&of, USE).unwrap());
    until("the database runs", || !asleep(&engine, &db));
    std::thread::sleep(Duration::from_millis(100));
    engine.sleep_now(&db).unwrap();
    joined(use_, "the use");
    assert!(asleep(&engine, &db));
    assert!(engine.lock().runtime[&db].returning.is_some());
}

/// The database that is used slept already when this daemon started: what depends on it was woken before it listened.
#[test]
fn a_used_sleeper_from_before_this_daemon_is_seen_back_before_what_needs_it() {
    let (_, world, engine) = up();
    let shop = network(&engine, "shop");
    let ports = format!("127.0.0.1:{}:5432", super::ports::free_port());
    let db = on(&engine, "db", shop.clone(), &ports, Sleep::After(3600));
    let api = on(&engine, "api", shop, "", Sleep::After(3600));
    compose(&engine, &db, "db", "");
    compose(&engine, &api, "api", "db:service_started:false");
    engine.sleep_now(&api).unwrap();
    engine.sleep_now(&db).unwrap();
    engine.lock().runtime.get_mut(&db).unwrap().returning = None;
    listens(&world, &db, &[]);
    engine.rouse(&db, USE).unwrap();
    std::thread::sleep(Duration::from_millis(300));
    assert!(asleep(&engine, &api), "its database does not listen yet");
    listens(&world, &db, &[5432]);
    until("the API is woken", || !asleep(&engine, &api));
}
