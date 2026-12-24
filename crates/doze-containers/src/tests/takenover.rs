//! The readiness of a run that began under a daemon before this one: the VM lives, that daemon was killed, and the
//! container was still starting.

use std::time::Duration;

use doze_containers_proto::control::{ReadyState, Sleep};
use doze_containers_proto::labels::{READY, READY_WITHIN};

use super::net::up;
use super::ready::{is, spec, started};
use super::vm::replaced;
use crate::testkit::{World, eventually, wakes};

/// The take-over goes on for a while after its containers are found: longer than a probe set there is due.
fn slowly(world: &World) {
    let long = || std::thread::sleep(Duration::from_millis(200));
    world.state.lock().unwrap().at_call = Some(("firewall", Box::new(long)));
}

/// It is probed by the daemon that takes it over, however long the rest of the take-over lasts: it becomes ready once
/// its probe passes, and late once its bound is over. Found "starting" for good: the first probe came before the
/// daemon had its agent, and no other followed.
#[test]
fn a_container_taken_over_while_it_starts_is_probed_until_it_is_ready_or_late() {
    let (fs, world, engine) = up();
    let labels = |within| [(READY, "log:up"), (READY_WITHIN, within)];
    let pg = started(&engine, spec("pg", 0, Sleep::Default, &labels("60s")));
    let never = started(&engine, spec("never", 0, Sleep::Default, &labels("2s")));
    assert!(is(&engine, &pg, ReadyState::Starting));
    world.state.lock().unwrap().streams.clear();
    slowly(&world);

    let engine = replaced(&fs, &world, engine);

    assert!(is(&engine, &pg, ReadyState::Starting));
    eventually("its stream is carried", || {
        world.state.lock().unwrap().streams.len() == 2
    });
    world.output(&pg, 1, b"up\n");
    eventually("ready by its log", || is(&engine, &pg, ReadyState::Ready));
    eventually("late", || is(&engine, &never, ReadyState::NotReady));
    assert!(wakes::of(&engine, "ready") > 1, "by its own probes");
}

/// One that ends before the take-over is done is watched by nobody.
#[test]
fn a_container_that_ends_during_the_take_over_is_not_probed() {
    let (fs, world, engine) = up();
    let labels = [(READY, "log:up"), (READY_WITHIN, "60s")];
    let id = started(&engine, spec("pg", 0, Sleep::After(60), &labels));
    let (ends, of) = (std::sync::Arc::clone(&world), id.clone());
    let then = move || {
        ends.exit(&of, 1);
        std::thread::sleep(Duration::from_millis(200));
    };
    world.state.lock().unwrap().at_call = Some(("firewall", Box::new(then)));

    let engine = replaced(&fs, &world, engine);

    eventually("over", || super::ready::ready(&engine, &id).is_none());
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(wakes::of(&engine, "ready"), 0);
    let inner = engine.lock();
    let service = inner.runtime.get(&id).and_then(|r| r.service.as_ref());
    assert!(
        service.is_none_or(|s| s.deadline().is_none()),
        "no idle clock"
    );
}
