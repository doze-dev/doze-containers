//! The whole wait of a sleeper's wake, and its parts. The wait is the caller's: from the use arriving to the
//! container's process running. When the VM slept too, part of it was the engine's (the VM's wake) and the rest
//! the container's; when the VM was awake there is no engine part. The two parts always add up to the wait.
//!
//! As stages, in order: `engine` and the VM's own stages after it, then `container` and the start's own stages
//! after it. A reader that wants the two parts takes the stages of those two names; the ones between are where
//! each part went.

use std::time::Instant;

use super::super::clock::millis;

/// The stage that is the engine's part of a wait: the VM's wake.
pub const ENGINE: &str = "engine";
/// The stage that is the container's part: everything else, to its process running.
pub const CONTAINER: &str = "container";

/// The VM's last wake by this daemon, on the engine's clock.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct VmWoke {
    /// When it began.
    pub began: Instant,
    /// When the agent was ready.
    pub ready: Instant,
    /// What its own `wake` event says it took.
    pub took_ms: u64,
    /// The names of its stages, in order.
    pub stages: Vec<String>,
}

/// A wait, split.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Whole {
    /// The engine's part, when the VM slept too.
    pub engine_ms: Option<u64>,
    /// The VM was asleep when the use came and was woken for it: the wait is a whole one, from everything
    /// asleep.
    pub from_asleep: bool,
    /// The stages as a `wake` carries them (see the module's documentation).
    pub stages: Vec<(String, u64)>,
}

/// Splits a wait of `took_ms` that began at `began`. `vm` is the VM's last wake; `stages` are the timed stages
/// of the start, which begin with the VM's own when the start ran on from the VM's wake.
///
/// - The VM was awake when the use came (no wake of it, or one that ended before): no engine part.
/// - The VM was woken for this use (its wake began within the wait): the engine's part is the VM's wake as its
///   own event says it, to the millisecond, so the figure is one wherever it is shown.
/// - The VM was already waking when the use came: the engine's part is what this caller waited for it, and the
///   VM's own stages, which began before the use, are left out.
#[must_use]
pub(crate) fn whole(
    vm: Option<&VmWoke>,
    began: Instant,
    took_ms: u64,
    stages: Vec<(String, u64)>,
) -> Whole {
    let part = |name: &str, ms: u64| (name.to_owned(), ms);
    let Some(vm) = vm.filter(|vm| vm.ready > began) else {
        let stages = std::iter::once(part(CONTAINER, took_ms))
            .chain(stages)
            .collect();
        return Whole {
            engine_ms: None,
            from_asleep: false,
            stages,
        };
    };
    let runs_on = stages.len() >= vm.stages.len()
        && stages
            .iter()
            .zip(&vm.stages)
            .all(|((name, _), of_vm)| name == of_vm);
    let mut of_start = stages;
    let mut of_vm: Vec<(String, u64)> = if runs_on {
        of_start.drain(..vm.stages.len()).collect()
    } else {
        Vec::new()
    };
    let from_asleep = vm.began >= began;
    let engine_ms = if from_asleep {
        vm.took_ms
    } else {
        of_vm.clear();
        millis(began, vm.ready)
    }
    .min(took_ms);
    let stages = std::iter::once(part(ENGINE, engine_ms))
        .chain(of_vm)
        .chain(std::iter::once(part(CONTAINER, took_ms - engine_ms)))
        .chain(of_start)
        .collect();
    Whole {
        engine_ms: Some(engine_ms),
        from_asleep,
        stages,
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::{VmWoke, Whole, whole};

    const START: [(&str, u64); 2] = [("root", 200), ("process", 71)];
    const COLD: [(&str, u64); 4] = [
        ("boot", 300),
        ("agent", 131),
        ("root", 200),
        ("process", 71),
    ];

    fn named(stages: &[(&str, u64)]) -> Vec<(String, u64)> {
        stages
            .iter()
            .map(|(n, ms)| ((*n).to_owned(), *ms))
            .collect()
    }

    /// A wake of the VM from `began_ms` to `ready_ms` after `t0`.
    fn vm(t0: Instant, began_ms: u64, ready_ms: u64) -> VmWoke {
        VmWoke {
            began: t0 + Duration::from_millis(began_ms),
            ready: t0 + Duration::from_millis(ready_ms),
            took_ms: ready_ms - began_ms,
            stages: vec!["boot".into(), "agent".into()],
        }
    }

    /// A use that came 1000 ms after `t0` and waited `took_ms`, split; the parts must be the whole wait.
    fn split(t0: Instant, vm: Option<VmWoke>, took_ms: u64, stages: &[(&str, u64)]) -> Whole {
        let began = t0 + Duration::from_millis(1000);
        let split = whole(vm.as_ref(), began, took_ms, named(stages));
        let parts: u64 = split
            .stages
            .iter()
            .filter(|(n, _)| n == "engine" || n == "container")
            .map(|(_, ms)| ms)
            .sum();
        assert_eq!(parts, took_ms, "the parts are the whole wait");
        split
    }

    /// What is expected: the engine's part, and whether the VM was asleep when the use came.
    fn sent(engine_ms: Option<u64>, from_asleep: bool, stages: &[(&str, u64)]) -> Whole {
        Whole {
            engine_ms,
            from_asleep,
            stages: named(stages),
        }
    }

    #[test]
    fn with_the_vm_awake_there_is_no_engine_part() {
        let t0 = Instant::now();
        let all = sent(
            None,
            false,
            &[("container", 271), ("root", 200), ("process", 71)],
        );
        assert_eq!(split(t0, None, 271, &START), all, "no wake by this daemon");
        let earlier = Some(vm(t0, 0, 431));
        assert_eq!(
            split(t0, earlier, 271, &START),
            all,
            "a wake before the use"
        );
    }

    #[test]
    fn a_vm_woken_for_the_use_is_the_engines_part_to_the_millisecond_of_its_own_wake() {
        let t0 = Instant::now();
        assert_eq!(
            split(t0, Some(vm(t0, 1000, 1431)), 702, &COLD),
            sent(
                Some(431),
                true,
                &[
                    ("engine", 431),
                    ("boot", 300),
                    ("agent", 131),
                    ("container", 271),
                    ("root", 200),
                    ("process", 71)
                ]
            )
        );
        // The start's stages did not run on from the VM's: the parts are the same, with the start's own after.
        assert_eq!(
            split(t0, Some(vm(t0, 1000, 1431)), 702, &START),
            sent(
                Some(431),
                true,
                &[
                    ("engine", 431),
                    ("container", 271),
                    ("root", 200),
                    ("process", 71)
                ]
            )
        );
    }

    #[test]
    fn a_vm_already_waking_is_the_engines_part_for_as_long_as_this_caller_waited() {
        let t0 = Instant::now();
        assert_eq!(
            split(t0, Some(vm(t0, 800, 1231)), 502, &COLD),
            sent(
                Some(231),
                false,
                &[
                    ("engine", 231),
                    ("container", 271),
                    ("root", 200),
                    ("process", 71)
                ]
            ),
            "the VM's own stages began before the use: left out"
        );
    }

    /// A wait cannot have a part longer than itself: a VM's wake rounded up past the wait is cut to it.
    #[test]
    fn the_engines_part_is_never_more_than_the_wait() {
        let t0 = Instant::now();
        assert_eq!(
            split(t0, Some(vm(t0, 1000, 1431)), 430, &[]),
            sent(Some(430), true, &[("engine", 430), ("container", 0)])
        );
    }
}
