//! The ports a container listens on, as its view tells them (`ContainerView::listening`): learned from the agent
//! without a wake and without a poll of their own, kept while it sleeps, never said once it has ended, and absent
//! from an agent that cannot say.

use std::time::{Duration, Instant};

use doze_containers_proto::control::{ContainerPhase, ContainerView, Sleep};
use doze_fs::sim::SimFs;
use doze_runspec::NetworkMode;

use super::net::{calls, on, up};
use super::waking::sleeper;
use crate::engine::Engine;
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
    engine.lock().runtime.get_mut(&id).unwrap().listening = Some((vec![3000, 9229], old));
    world.state.lock().unwrap().listening = Some(vec![3000]);
    engine.stats_all().unwrap();
    assert_eq!(calls(&world, "listening"), asked + 1);
    assert_eq!(view(&engine, &id).listening, Some(vec![3000]));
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
    engine.lock().runtime.get_mut(&id).unwrap().listening = Some((vec![5432], Instant::now()));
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
