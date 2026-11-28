//! Whatever happens, in whatever order, the machines never ask for the impossible.
#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

use doze_containers_policy::{
    MINUTE, Pressure, Service, ServiceAction, ServiceConfig, ServiceState, SleepRule, Vm, VmAction,
    VmState, WarmWindow,
};
use proptest::prelude::*;

#[derive(Debug, Clone)]
enum VmEvent {
    Hold,
    Release,
    Touch,
    Done(bool),
    Tick,
    Pressure(u8),
    Keyboard(bool),
    Died,
}

fn vm_event() -> impl Strategy<Value = VmEvent> {
    prop_oneof![
        Just(VmEvent::Hold),
        Just(VmEvent::Release),
        Just(VmEvent::Touch),
        any::<bool>().prop_map(VmEvent::Done),
        Just(VmEvent::Tick),
        (0u8..3).prop_map(VmEvent::Pressure),
        any::<bool>().prop_map(VmEvent::Keyboard),
        Just(VmEvent::Died),
    ]
}

fn window() -> impl Strategy<Value = WarmWindow> {
    prop_oneof![
        Just(WarmWindow::Off),
        Just(WarmWindow::Always),
        (1u64..120).prop_map(|m| WarmWindow::For(m * MINUTE)),
        (1u64..120).prop_map(|m| WarmWindow::Adaptive(m * MINUTE)),
    ]
}

proptest! {
    /// The engine does what it is told and reports back; the VM must never be told to start while it is not stopped,
    /// to stop while something holds it, or be left stopped while something holds it and no start has failed.
    #[test]
    fn the_vm_is_never_asked_for_the_impossible(
        warm in window(),
        events in proptest::collection::vec((vm_event(), 0u64..20 * MINUTE), 0..200),
    ) {
        let mut vm = Vm::new(warm);
        let (mut now, mut holds) = (0u64, 0u32);
        for (event, step) in events {
            now += step;
            let before = vm.state();
            let action = match event {
                VmEvent::Hold => { holds += 1; vm.hold(now) }
                VmEvent::Release if holds > 0 => { holds -= 1; vm.release(now) }
                VmEvent::Release => vm.tick(now),
                VmEvent::Touch => vm.touch(now),
                VmEvent::Done(ok) => match before {
                    VmState::Starting if ok => vm.started(now),
                    VmState::Starting => { vm.start_failed(); None }
                    VmState::Stopping => vm.stopped(now),
                    _ => vm.tick(now),
                },
                VmEvent::Tick => vm.tick(now),
                VmEvent::Pressure(p) => vm.set_pressure([Pressure::Normal, Pressure::Warn, Pressure::Critical][p as usize], now),
                VmEvent::Keyboard(k) => vm.set_at_keyboard(k, now),
                VmEvent::Died if before == VmState::Up => vm.stopped(now),
                VmEvent::Died => vm.tick(now),
            };
            match action {
                Some(VmAction::Start) => prop_assert_eq!(vm.state(), VmState::Starting),
                Some(VmAction::Stop) => {
                    // straight after a start that nothing holds (a touch with the window off) is allowed too
                    prop_assert!(matches!(before, VmState::Up | VmState::Starting));
                    prop_assert_eq!(holds, 0, "stopped while held");
                }
                None => {}
            }
            prop_assert_eq!(vm.holds(), holds);
            if holds > 0 && vm.state() == VmState::Stopped {
                prop_assert!(vm.failed(), "held, stopped, and no start asked for");
            }
            if let Some(at) = vm.deadline() {
                prop_assert!(at > now || vm.state() != VmState::Up, "a deadline in the past was not acted on");
            }
        }
    }

    #[test]
    fn a_service_is_never_asked_for_the_impossible(
        never in any::<bool>(),
        hot_hold in 0u64..60_000,
        events in proptest::collection::vec((0u8..7, 0u64..3 * MINUTE), 0..200),
    ) {
        let sleep = if never { SleepRule::Never } else { SleepRule::After(2 * MINUTE) };
        let mut s = Service::new(ServiceConfig { sleep, hot_hold, feedback_after: 1000 });
        let (mut now, mut open) = (0u64, 0u32);
        for (event, step) in events {
            now += step;
            let before = s.state();
            let action = match event {
                0 => { open += 1; s.connection_opened(now) }
                1 if open > 0 && before != ServiceState::Asleep => { open -= 1; s.connection_closed(now) }
                2 => s.activity(now),
                3 if before == ServiceState::Waking => s.started(now),
                4 if before == ServiceState::Waking => { let a = s.start_failed(now); open = 0; a }
                5 => { s.exited(now); open = 0; None }
                _ => s.tick(now),
            };
            match action {
                Some(ServiceAction::Start) => prop_assert_eq!(before, ServiceState::Asleep),
                Some(ServiceAction::Thaw) => prop_assert_eq!(before, ServiceState::Frozen),
                Some(ServiceAction::Freeze) => {
                    prop_assert_eq!(before, ServiceState::Awake);
                    prop_assert!(!never && open == 0);
                }
                Some(ServiceAction::Stop) => prop_assert!(!never && open == 0 && before != ServiceState::Asleep),
                Some(ServiceAction::ShowWaking) => prop_assert_eq!(before, ServiceState::Waking),
                Some(ServiceAction::RefuseWaiting) | None => {}
            }
            prop_assert_eq!(s.connections(), open);
            if open > 0 {
                prop_assert!(s.needs_vm(), "connections open and the service asleep");
            }
        }
    }
}
