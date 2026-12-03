//! Giving the Mac its memory back (`engine/reclaim.rs`): a balloon cycle only for what macOS has compressed, the
//! early sleep of a heavy idle VM when asked for, and the Mac's memory pressure in the warm window.

use std::sync::Arc;
use std::time::Duration;

use doze_containers_proto::control::VmPhase;
use doze_fs::sim::SimFs;

use crate::config::Config;
use crate::engine::{CreateSpec, Engine};
use crate::state::Phase;
use crate::testkit::{IMAGE, World, config, engine, eventually};
use crate::vmm::VmStatus;

/// A VM's memory as the helper reports it, in MiB: its footprint, and how much of it is resident.
fn memory(world: &World, footprint_mb: u64, resident_mb: u64, pressure: u8) {
    world.state.lock().unwrap().memory = Some(VmStatus {
        pid: 1,
        footprint_bytes: (footprint_mb + 9) << 20,
        started_ms: 1,
        vm_footprint_bytes: footprint_mb << 20,
        vm_resident_bytes: resident_mb << 20,
        pressure,
    });
}

fn balloons(world: &World) -> Vec<Option<u32>> {
    world.state.lock().unwrap().balloons.clone()
}

fn up(settings: Config) -> (Arc<World>, Arc<Engine<SimFs>>) {
    let (fs, world) = (SimFs::new(), Arc::new(World::default()));
    let engine = engine(&fs, &world, settings);
    engine.pull(IMAGE, None, &mut |_| {}).unwrap();
    (world, engine)
}

/// A container that runs and ends: the VM is used, then idle.
fn run_once(engine: &Arc<Engine<SimFs>>, world: &World, name: &str) {
    let spec = CreateSpec {
        name: Some(name.to_owned()),
        image: IMAGE.to_owned(),
        ..CreateSpec::default()
    };
    let id = engine.create(spec).unwrap().id;
    engine.start(&id).unwrap();
    world.exit(&id, 0);
    eventually("it has exited", || {
        engine.inspect(&id).unwrap().phase == Phase::Exited
    });
}

/// The balloon frees only pages macOS has compressed: an idle VM whose memory is all resident gets no cycle (it
/// would give nothing back and empty the guest's page cache); once macOS has compressed some of it, the look that
/// follows gives that back, and not again within a minute. A helper that does not say gets no such cycle at all.
#[test]
fn an_idle_vm_is_reclaimed_only_for_what_macos_has_compressed() {
    let mut settings = config();
    settings.reclaim_check_ms = 20;
    let (world, engine) = up(settings);
    // A status with no word on the VM's memory (the helper did not find the VM's process): only the footprint.
    world.state.lock().unwrap().memory = Some(VmStatus {
        pid: 1,
        footprint_bytes: 400 << 20,
        started_ms: 1,
        ..VmStatus::default()
    });
    engine.agent().unwrap();
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(balloons(&world), [], "no word on compression, no cycle");
    // All of it in RAM: 11 MB beyond the resident size.
    memory(&world, 391, 380, 1);
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(balloons(&world), [], "nothing compressed, no cycle");
    // macOS compressed 291 MB of it.
    memory(&world, 391, 100, 1);
    eventually("a cycle", || balloons(&world) == [Some(128), None]);
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(
        balloons(&world),
        [Some(128), None],
        "one cycle, not one every look"
    );
}

/// The idle reclaim after a container ends follows the same rule.
#[test]
fn the_reclaim_after_the_last_container_ends_waits_for_compressed_memory() {
    let mut settings = config();
    settings.reclaim_idle_ms = Some(10);
    settings.reclaim_check_ms = 3_600_000;
    let (world, engine) = up(settings);
    memory(&world, 400, 395, 1);
    run_once(&engine, &world, "resident");
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(balloons(&world), [], "all resident: no cycle");
    memory(&world, 400, 100, 1);
    run_once(&engine, &world, "compressed");
    eventually("a cycle", || balloons(&world) == [Some(128), None]);
}

/// `sleep_heavy_ms`: a VM that ran something heavy sleeps once idle that long; one that ran something small
/// stays warm.
#[test]
fn a_heavy_idle_vm_sleeps_when_asked_and_a_light_one_stays_warm() {
    let mut settings = config();
    settings.sleep_heavy_ms = Some(30);
    settings.reclaim_idle_ms = None;
    let (world, engine) = up(settings);
    memory(&world, 150, 150, 1);
    run_once(&engine, &world, "light");
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(world.state.lock().unwrap().stops, 0, "a light VM stays up");
    assert_eq!(engine.engine_view().vm, VmPhase::Awake);
    memory(&world, 600, 600, 1);
    run_once(&engine, &world, "heavy");
    eventually("the VM sleeps", || world.state.lock().unwrap().stops == 1);
    assert_eq!(engine.engine_view().vm, VmPhase::Asleep);
    // And it wakes again for the next run.
    run_once(&engine, &world, "after");
    assert_eq!(world.state.lock().unwrap().boots, 2);
}

/// Without the setting a heavy VM keeps its warm window.
#[test]
fn with_the_setting_off_a_heavy_idle_vm_stays_warm() {
    let mut settings = config();
    settings.sleep_heavy_ms = None;
    settings.reclaim_idle_ms = None;
    let (world, engine) = up(settings);
    memory(&world, 600, 600, 1);
    run_once(&engine, &world, "heavy");
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(world.state.lock().unwrap().stops, 0);
}

/// The default is the owner's: a heavy VM sleeps after 60 s idle.
#[test]
fn a_heavy_idle_vm_sleeps_after_sixty_seconds_by_default() {
    assert_eq!(
        crate::config::Config::new(
            std::path::Path::new("/d"),
            std::path::Path::new("/r"),
            std::path::Path::new("/a")
        )
        .sleep_heavy_ms,
        Some(60_000)
    );
}

/// The Mac's memory pressure reaches the warm window: "warn" shortens it to a quarter, "critical" puts an idle VM
/// to sleep at once.
#[test]
fn the_macs_memory_pressure_reaches_the_warm_window() {
    let mut settings = config();
    settings.reclaim_check_ms = 20;
    let (world, engine) = up(settings.clone());
    memory(&world, 150, 150, 1);
    run_once(&engine, &world, "one");
    let normal = engine.engine_view().sleeps_at_ms.unwrap();
    memory(&world, 150, 150, 2);
    eventually("a quarter of the window", || {
        engine
            .engine_view()
            .sleeps_at_ms
            .is_some_and(|at| at + settings.warm_ms / 2 < normal)
    });
    assert_eq!(world.state.lock().unwrap().stops, 0, "warn: still up");
    memory(&world, 150, 150, 4);
    eventually("critical: asleep", || {
        world.state.lock().unwrap().stops == 1
    });
}
