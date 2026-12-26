//! The ports a container listens on, as its view tells them (`ContainerView::listening`): learned from the agent
//! without a wake and without a poll of their own, kept while it sleeps, never said once it has ended, and absent
//! from an agent that cannot say.

use std::sync::Arc;
use std::time::{Duration, Instant};

use doze_containers_proto::control::{ContainerPhase, ContainerView, Sleep};
use doze_fs::sim::SimFs;
use doze_runspec::NetworkMode;

use super::net::{calls, on, up};
use super::waking::sleeper;
use crate::engine::Engine;
use crate::engine::listening::Heard;
use crate::testkit::eventually;

fn view(engine: &Engine<SimFs>, id: &str) -> ContainerView {
    engine.view(&engine.inspect(id).unwrap())
}

#[test]
fn a_running_containers_ports_are_learned_after_its_start_and_the_view_asks_nothing() {
    let (_, world, engine) = up();
    world.state.lock().unwrap().listening = Some(vec![3000, 9229]);
    let id = on(&engine, "api", NetworkMode::Bridge, "", Sleep::Default);
    eventually("the first look after the start", || {
        view(&engine, &id).listening == Some(vec![3000, 9229])
    });
    let asked = calls(&world, "listening");
    for _ in 0..5 {
        view(&engine, &id);
    }
    assert_eq!(
        calls(&world, "listening"),
        asked,
        "a view asks the agent nothing"
    );

    // A `stats` within the look's interval asks nothing more; one after it looks again and takes the change.
    engine.stats_all().unwrap();
    assert_eq!(calls(&world, "listening"), asked);
    let old = Instant::now().checked_sub(Duration::from_secs(11)).unwrap();
    engine.lock().runtime.get_mut(&id).unwrap().listening =
        Some((Heard::open(vec![3000, 9229]), old));
    world.state.lock().unwrap().listening = Some(vec![3000]);
    engine.stats_all().unwrap();
    assert_eq!(calls(&world, "listening"), asked + 1);
    assert_eq!(view(&engine, &id).listening, Some(vec![3000]));
}

/// A server told to end closes its ports and then takes its time over the rest. A look in that time found nothing, and
/// the wake had no port to wait for.
#[test]
fn a_look_while_a_container_is_ending_for_its_sleep_does_not_replace_its_list() {
    let (_, world, engine) = up();
    world.state.lock().unwrap().listening = Some(vec![5432]);
    let id = on(&engine, "db", NetworkMode::Bridge, "", Sleep::After(3600));
    eventually("the first look after the start", || {
        view(&engine, &id).listening == Some(vec![5432])
    });
    let (looks, of) = (Arc::clone(&engine), id.clone());
    let look = Box::new(move || {
        let agent = looks.lock().agent.clone().unwrap();
        looks.look_listening(&*agent, &[of], true);
    });
    {
        let mut state = world.state.lock().unwrap();
        state.at_call = Some(("signal", look));
        state.listening = Some(Vec::new());
    }
    engine.sleep_now(&id).unwrap();
    assert_eq!(view(&engine, &id).listening, Some(vec![5432]));
}

#[test]
fn an_agent_without_the_feature_is_never_asked_and_the_view_says_nothing() {
    let (_, world, engine) = up();
    let id = on(&engine, "api", NetworkMode::Bridge, "", Sleep::Default);
    eventually("the first sample", || {
        view(&engine, &id).memory_bytes.is_some()
    });
    engine.stats_all().unwrap();
    assert_eq!(calls(&world, "listening"), 0);
    assert_eq!(view(&engine, &id).listening, None);
}

#[test]
fn asleep_it_keeps_its_last_list_and_nothing_is_woken_to_ask() {
    let (_, world, engine) = up();
    world.state.lock().unwrap().listening = Some(vec![5432]);
    let id = sleeper(&engine, &world, "pg", "");
    // Its run was too short for a look: say one was taken before it slept.
    engine.lock().runtime.get_mut(&id).unwrap().listening =
        Some((Heard::open(vec![5432]), Instant::now()));
    let asked = calls(&world, "listening");
    let asleep = view(&engine, &id);
    assert_eq!(asleep.phase, ContainerPhase::Asleep);
    assert_eq!(asleep.listening, Some(vec![5432]));
    assert!(!world.running().contains(&id), "still asleep");
    assert_eq!(calls(&world, "listening"), asked);
}

#[test]
fn once_it_has_ended_its_ports_are_not_said() {
    let (_, world, engine) = up();
    world.state.lock().unwrap().listening = Some(vec![8080]);
    let id = on(&engine, "web", NetworkMode::Bridge, "", Sleep::Default);
    eventually("the first look", || view(&engine, &id).listening.is_some());
    engine.stop(&id, Some(1)).unwrap();
    let ended = view(&engine, &id);
    assert_eq!(ended.phase, ContainerPhase::Exited);
    assert_eq!(ended.listening, None);
}

/// A second after a container's process starts the engine looks at what it listens on, then samples its memory, and
/// tells everyone the container after each (`first_sample`): two container events with no Docker event beside them.
/// Waits for both, from a subscription made before the start, so that a test that counts the events of looks of its
/// own counts none of those.
fn first_sample_told(
    early: &std::sync::mpsc::Receiver<std::sync::Arc<crate::state::Happening>>,
    id: &str,
) {
    let until = Instant::now() + crate::testkit::PATIENCE;
    let mut told = 0;
    while told < 2 {
        let left = until.saturating_duration_since(Instant::now());
        let heard = early
            .recv_timeout(left)
            .expect("the first look and the first sample were not both told");
        if heard.docker.is_none()
            && matches!(&heard.what, crate::state::What::Container { id: of } if of == id)
        {
            told += 1;
        }
    }
}

/// Looks at `id` now, as a start's later look does, and returns the container events it raised.
fn look_now(engine: &std::sync::Arc<Engine<SimFs>>, id: &str) -> usize {
    let (_, live) = engine.subscribe(None);
    let agent = engine.lock().agent.clone().unwrap();
    engine.look_listening(&*agent, &[id.to_owned()], true);
    live.try_iter()
        .filter(|h| matches!(&h.what, crate::state::What::Container { id: of } if of == id))
        .count()
}

#[test]
fn an_agent_that_splits_its_ports_has_the_loopback_ones_said_apart() {
    let (_, world, engine) = up();
    {
        let mut state = world.state.lock().unwrap();
        state.listening = Some(Vec::new());
        state.loopback = Some(vec![5173]);
    }
    let id = on(&engine, "vite", NetworkMode::Bridge, "", Sleep::Default);
    eventually("the first look", || {
        view(&engine, &id).loopback_only.is_some()
    });
    let seen = view(&engine, &id);
    assert_eq!(
        (seen.listening, seen.loopback_only),
        (Some(Vec::new()), Some(vec![5173]))
    );
    // Asked in the split form alone: never the older one besides.
    assert!(calls(&world, "listeners") >= 1);
    assert_eq!(calls(&world, "listening"), 0);
}

#[test]
fn a_look_that_hears_the_same_tells_no_one_and_a_change_in_either_list_is_told_once() {
    let (_, world, engine) = up();
    {
        let mut state = world.state.lock().unwrap();
        state.listening = Some(Vec::new());
        state.loopback = Some(vec![5173]);
    }
    let (_, early) = engine.subscribe(None);
    let id = on(&engine, "vite", NetworkMode::Bridge, "", Sleep::Default);
    eventually("the first look", || {
        view(&engine, &id).loopback_only.is_some()
    });
    first_sample_told(&early, &id);
    // The same answer again, twice: nothing changed, so nothing is told.
    assert_eq!(look_now(&engine, &id), 0);
    assert_eq!(look_now(&engine, &id), 0);
    // The server is restarted on 0.0.0.0: its port moves from one list to the other, told once.
    {
        let mut state = world.state.lock().unwrap();
        state.listening = Some(vec![5173]);
        state.loopback = Some(Vec::new());
    }
    assert_eq!(look_now(&engine, &id), 1);
    assert_eq!(look_now(&engine, &id), 0);
    let seen = view(&engine, &id);
    assert_eq!(
        (seen.listening, seen.loopback_only),
        (Some(vec![5173]), Some(Vec::new()))
    );
}

#[test]
fn an_agent_with_the_older_feature_alone_leaves_the_loopback_list_unknown() {
    let (_, world, engine) = up();
    world.state.lock().unwrap().listening = Some(vec![8080]);
    let id = on(&engine, "web", NetworkMode::Bridge, "", Sleep::Default);
    eventually("the first look", || view(&engine, &id).listening.is_some());
    assert_eq!(view(&engine, &id).loopback_only, None);
    assert_eq!(calls(&world, "listeners"), 0);
}

#[test]
fn once_it_has_ended_its_loopback_ports_are_not_said_and_asleep_they_are_kept() {
    let (_, world, engine) = up();
    {
        let mut state = world.state.lock().unwrap();
        state.listening = Some(Vec::new());
        state.loopback = Some(vec![5000]);
    }
    let id = sleeper(&engine, &world, "flask", "");
    engine.lock().runtime.get_mut(&id).unwrap().listening = Some((
        Heard {
            open: Vec::new(),
            loopback: Some(vec![5000]),
        },
        Instant::now(),
    ));
    let asleep = view(&engine, &id);
    assert_eq!(asleep.phase, ContainerPhase::Asleep);
    assert_eq!(asleep.loopback_only, Some(vec![5000]));
    let id = on(&engine, "web", NetworkMode::Bridge, "", Sleep::Default);
    eventually("the first look", || {
        view(&engine, &id).loopback_only.is_some()
    });
    engine.stop(&id, Some(1)).unwrap();
    assert_eq!(view(&engine, &id).loopback_only, None);
}

/// A restart closes the listeners at the container's name with its other ports. The new run's first answer is
/// most often the old run's (the same server on the same port), and it was compared with the answer kept from
/// the old run: nothing had changed, so nothing was opened, and the name refused the port for the whole run.
#[test]
fn a_new_run_forgets_what_the_last_one_listened_on() {
    let (_, world, engine) = up();
    world.state.lock().unwrap().listening = Some(vec![3000]);
    let id = on(&engine, "api", NetworkMode::Bridge, "", Sleep::Default);
    eventually("the first look after the start", || {
        view(&engine, &id).listening == Some(vec![3000])
    });

    engine.restart(&id, Some(1)).unwrap();
    assert!(
        engine.lock().runtime[&id].listening.is_none(),
        "the old run's answer is not the new run's"
    );
    let (_, live) = engine.subscribe(None);
    eventually(
        "the new run's look is news, though it equals the old",
        || {
            live.try_iter().any(|h| {
                h.docker.is_none()
                    && matches!(&h.what, crate::state::What::Container { id: of } if *of == id)
            })
        },
    );
    assert_eq!(view(&engine, &id).listening, Some(vec![3000]));
}
