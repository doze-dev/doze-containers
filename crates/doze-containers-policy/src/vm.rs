use crate::Millis;

/// How long the VM stays up after its last use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WarmWindow {
    /// Stop as soon as nothing needs it.
    Off,
    /// Stay up this long.
    For(Millis),
    /// Stay up at most this long, and less if the person's own gaps say less is enough (see [`crate::Gaps`]).
    Adaptive(Millis),
    /// Never stop on its own.
    Always,
}

/// What the host says about its memory.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Pressure {
    /// Plenty.
    Normal,
    /// Getting short: the warm window is a quarter of itself.
    Warn,
    /// Short: an idle VM stops now.
    Critical,
}

/// Where the VM is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VmState {
    /// Not running; costs nothing.
    Stopped,
    /// Asked to start; not yet up.
    Starting,
    /// Running.
    Up,
    /// Asked to stop; not yet down.
    Stopping,
}

/// What the engine must do now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VmAction {
    /// Boot the VM, then call [`Vm::started`] or [`Vm::start_failed`].
    Start,
    /// Shut the VM down, then call [`Vm::stopped`].
    Stop,
}

/// While the person is at the keyboard a warm VM is kept past its window, but not past this many windows.
const AT_KEYBOARD_FACTOR: u64 = 4;

/// The VM's sleep and wake, as a machine fed events.
#[derive(Debug, Clone)]
pub struct Vm {
    state: VmState,
    warm: WarmWindow,
    learned: Option<Millis>,
    /// How many things need the VM right now (running containers, open sessions).
    holds: u32,
    last_use: Millis,
    pressure: Pressure,
    at_keyboard: bool,
    /// Something asked for the VM while it was stopping.
    wanted_again: bool,
    /// The last start failed and nothing has asked again since.
    failed: bool,
}

impl Vm {
    /// A stopped VM with this warm window.
    #[must_use]
    pub fn new(warm: WarmWindow) -> Self {
        Self {
            state: VmState::Stopped,
            warm,
            learned: None,
            holds: 0,
            last_use: 0,
            pressure: Pressure::Normal,
            at_keyboard: false,
            wanted_again: false,
            failed: false,
        }
    }

    /// Where the VM is.
    #[must_use]
    pub fn state(&self) -> VmState {
        self.state
    }

    /// How many things hold it up.
    #[must_use]
    pub fn holds(&self) -> u32 {
        self.holds
    }

    /// Whether the last start failed and nothing has asked for the VM since. The engine shows the failure; the VM is
    /// not started again until something asks, because nothing on the wake path retries by itself.
    #[must_use]
    pub fn failed(&self) -> bool {
        self.failed
    }

    /// Something needs the VM until it calls [`Vm::release`]: a container is running, a session is open.
    pub fn hold(&mut self, now: Millis) -> Option<VmAction> {
        self.holds = self.holds.saturating_add(1);
        self.wake(now)
    }

    /// The other half of [`Vm::hold`]. The warm window counts from here.
    pub fn release(&mut self, now: Millis) -> Option<VmAction> {
        self.holds = self.holds.saturating_sub(1);
        self.last_use = self.last_use.max(now);
        self.settle(now)
    }

    /// [`Vm::release`] for a caller that cannot carry out a `Stop` where it stands (it holds a lock the stop needs):
    /// the hold is let go and the window counts from here, and nothing is decided. The decision is the next
    /// [`Vm::tick`]'s, at [`Vm::deadline`], which is now if there is no window.
    pub fn let_go(&mut self, now: Millis) {
        self.holds = self.holds.saturating_sub(1);
        self.last_use = self.last_use.max(now);
    }

    /// A use that holds nothing: a `.doze` name was looked up, the Containers page was opened, `doze up` began. The VM
    /// starts if it is stopped (doing the start early is the only prewarming that helps) and its window starts again.
    pub fn touch(&mut self, now: Millis) -> Option<VmAction> {
        self.wake(now)
    }

    fn wake(&mut self, now: Millis) -> Option<VmAction> {
        self.last_use = self.last_use.max(now);
        self.failed = false;
        match self.state {
            VmState::Stopped => {
                self.state = VmState::Starting;
                Some(VmAction::Start)
            }
            VmState::Stopping => {
                self.wanted_again = true;
                None
            }
            VmState::Starting | VmState::Up => None,
        }
    }

    /// The start asked for has finished.
    pub fn started(&mut self, now: Millis) -> Option<VmAction> {
        if self.state == VmState::Starting {
            self.state = VmState::Up;
            self.last_use = self.last_use.max(now);
        }
        self.settle(now)
    }

    /// [`Vm::started`] for a caller that cannot carry out a `Stop` where it stands: the VM is up, and whether it
    /// stays is the next [`Vm::tick`]'s to say.
    pub fn came_up(&mut self, now: Millis) {
        if self.state == VmState::Starting {
            self.state = VmState::Up;
            self.last_use = self.last_use.max(now);
        }
    }

    /// The VM died under what held it. It is stopped, and is not started again until something asks
    /// ([`Vm::stopped`] would start it again for its holds). The holds are not touched: each holder lets go of its
    /// own when it learns that what it held the VM for is gone (a hold taken since is for the next VM).
    pub fn died(&mut self) {
        self.state = VmState::Stopped;
        self.wanted_again = false;
    }

    /// The start asked for did not work. The VM is stopped and stays so until something asks again.
    pub fn start_failed(&mut self) {
        if self.state == VmState::Starting {
            self.state = VmState::Stopped;
            self.failed = true;
        }
    }

    /// The stop asked for has finished (or the VM died by itself). Starts again if something asked meanwhile or
    /// still holds it.
    pub fn stopped(&mut self, now: Millis) -> Option<VmAction> {
        let again = std::mem::take(&mut self.wanted_again) || self.holds > 0;
        self.state = VmState::Stopped;
        if again { self.wake(now) } else { None }
    }

    /// The clock has moved. Call at [`Vm::deadline`], or more often.
    pub fn tick(&mut self, now: Millis) -> Option<VmAction> {
        self.settle(now)
    }

    /// The host's memory pressure changed.
    pub fn set_pressure(&mut self, pressure: Pressure, now: Millis) -> Option<VmAction> {
        self.pressure = pressure;
        self.settle(now)
    }

    /// The person started or stopped using the machine.
    pub fn set_at_keyboard(&mut self, at_keyboard: bool, now: Millis) -> Option<VmAction> {
        self.at_keyboard = at_keyboard;
        self.settle(now)
    }

    /// The setting changed.
    pub fn set_warm(&mut self, warm: WarmWindow, now: Millis) -> Option<VmAction> {
        self.warm = warm;
        self.settle(now)
    }

    /// What this person's gaps suggest (see [`crate::Gaps::suggest`]); only [`WarmWindow::Adaptive`] uses it.
    pub fn set_learned(&mut self, window: Option<Millis>, now: Millis) -> Option<VmAction> {
        self.learned = window;
        self.settle(now)
    }

    /// The warm window as set (before memory pressure or the person at the keyboard change what is in force).
    #[must_use]
    pub fn warm(&self) -> WarmWindow {
        self.warm
    }

    /// How long an idle VM stays up as things stand, or `None` for ever.
    #[must_use]
    pub fn window(&self) -> Option<Millis> {
        let base = match self.warm {
            WarmWindow::Off => 0,
            WarmWindow::For(w) => w,
            WarmWindow::Adaptive(max) => self.learned.map_or(max, |l| l.min(max)),
            WarmWindow::Always => return None,
        };
        Some(match self.pressure {
            Pressure::Critical => 0,
            Pressure::Warn => base / 4,
            Pressure::Normal if self.at_keyboard => base.saturating_mul(AT_KEYBOARD_FACTOR),
            Pressure::Normal => base,
        })
    }

    /// When the VM would stop if nothing else happened, or `None` if it would not.
    #[must_use]
    pub fn deadline(&self) -> Option<Millis> {
        if self.state != VmState::Up || self.holds > 0 {
            return None;
        }
        self.window().map(|w| self.last_use.saturating_add(w))
    }

    fn settle(&mut self, now: Millis) -> Option<VmAction> {
        match self.deadline() {
            Some(at) if now >= at => {
                self.state = VmState::Stopping;
                Some(VmAction::Stop)
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MINUTE;

    fn up(warm: WarmWindow) -> Vm {
        let mut vm = Vm::new(warm);
        assert_eq!(vm.hold(0), Some(VmAction::Start));
        assert_eq!(vm.started(0), None);
        vm
    }

    #[test]
    fn it_stays_up_while_held_and_for_the_window_after() {
        let mut vm = up(WarmWindow::For(30 * MINUTE));
        assert_eq!(vm.tick(10 * 60 * MINUTE), None, "held: however long");
        assert_eq!(vm.release(1000), None);
        assert_eq!(vm.deadline(), Some(1000 + 30 * MINUTE));
        assert_eq!(vm.tick(1000 + 30 * MINUTE - 1), None);
        assert_eq!(vm.tick(1000 + 30 * MINUTE), Some(VmAction::Stop));
        assert_eq!(vm.state(), VmState::Stopping);
        assert_eq!(vm.stopped(1000 + 30 * MINUTE + 50), None);
        assert_eq!(vm.state(), VmState::Stopped);
    }

    #[test]
    fn a_touch_starts_it_and_restarts_the_window() {
        let mut vm = Vm::new(WarmWindow::For(5 * MINUTE));
        assert_eq!(vm.touch(0), Some(VmAction::Start));
        assert_eq!(vm.touch(10), None, "already starting");
        vm.started(300);
        assert_eq!(vm.deadline(), Some(300 + 5 * MINUTE));
        vm.touch(4 * MINUTE);
        assert_eq!(vm.deadline(), Some(9 * MINUTE));
    }

    #[test]
    fn off_stops_at_once_and_always_never() {
        let mut off = up(WarmWindow::Off);
        assert_eq!(off.release(500), Some(VmAction::Stop));
        let mut always = up(WarmWindow::Always);
        assert_eq!(always.release(500), None);
        assert_eq!(always.deadline(), None);
        assert_eq!(always.tick(u64::MAX), None);
        assert_eq!(
            always.set_pressure(Pressure::Critical, 600),
            None,
            "Always is the person's word"
        );
    }

    #[test]
    fn pressure_shortens_the_window() {
        let mut vm = up(WarmWindow::For(40 * MINUTE));
        vm.release(0);
        assert_eq!(vm.set_pressure(Pressure::Warn, MINUTE), None);
        assert_eq!(vm.deadline(), Some(10 * MINUTE));
        assert_eq!(
            vm.set_pressure(Pressure::Critical, 2 * MINUTE),
            Some(VmAction::Stop)
        );
    }

    #[test]
    fn pressure_never_stops_a_held_vm() {
        let mut vm = up(WarmWindow::For(MINUTE));
        assert_eq!(vm.set_pressure(Pressure::Critical, 5 * MINUTE), None);
        assert_eq!(vm.release(6 * MINUTE), Some(VmAction::Stop));
    }

    #[test]
    fn at_the_keyboard_it_is_kept_longer_but_not_for_ever() {
        let mut vm = up(WarmWindow::For(10 * MINUTE));
        vm.release(0);
        vm.set_at_keyboard(true, 0);
        assert_eq!(vm.tick(39 * MINUTE), None);
        assert_eq!(
            vm.set_at_keyboard(false, 39 * MINUTE),
            Some(VmAction::Stop),
            "away, and long past the window"
        );
        let mut vm = up(WarmWindow::For(10 * MINUTE));
        vm.release(0);
        vm.set_at_keyboard(true, 0);
        assert_eq!(vm.tick(40 * MINUTE), Some(VmAction::Stop));
    }

    #[test]
    fn adaptive_uses_what_was_learned_up_to_the_setting() {
        let mut vm = up(WarmWindow::Adaptive(30 * MINUTE));
        vm.release(0);
        assert_eq!(vm.window(), Some(30 * MINUTE));
        vm.set_learned(Some(12 * MINUTE), 0);
        assert_eq!(vm.window(), Some(12 * MINUTE));
        vm.set_learned(Some(90 * MINUTE), 0);
        assert_eq!(vm.window(), Some(30 * MINUTE));
    }

    #[test]
    fn asked_for_while_stopping_it_starts_again_after() {
        let mut vm = up(WarmWindow::Off);
        assert_eq!(vm.release(10), Some(VmAction::Stop));
        assert_eq!(vm.hold(20), None, "it cannot start until it has stopped");
        assert_eq!(vm.stopped(60), Some(VmAction::Start));
        assert_eq!(vm.state(), VmState::Starting);
    }

    #[test]
    fn a_failed_start_is_not_retried_until_asked() {
        let mut vm = Vm::new(WarmWindow::For(MINUTE));
        assert_eq!(vm.hold(0), Some(VmAction::Start));
        vm.start_failed();
        assert!(vm.failed());
        assert_eq!(vm.tick(10 * MINUTE), None);
        assert_eq!(vm.state(), VmState::Stopped);
        assert_eq!(vm.touch(11 * MINUTE), Some(VmAction::Start), "asked again");
        assert!(!vm.failed());
    }

    #[test]
    fn a_vm_that_dies_while_held_is_started_again() {
        let mut vm = up(WarmWindow::For(MINUTE));
        assert_eq!(vm.stopped(5000), Some(VmAction::Start));
    }

    #[test]
    fn the_forms_that_do_not_decide_leave_the_stop_to_the_next_tick() {
        let mut vm = Vm::new(WarmWindow::Off);
        assert_eq!(vm.touch(0), Some(VmAction::Start));
        vm.came_up(5);
        assert_eq!(vm.state(), VmState::Up, "up, not stopping");
        assert_eq!(vm.deadline(), Some(5), "and due at once");
        assert_eq!(vm.tick(5), Some(VmAction::Stop));

        let mut vm = up(WarmWindow::Off);
        vm.let_go(700);
        assert_eq!((vm.holds(), vm.state()), (0, VmState::Up));
        assert_eq!(vm.deadline(), Some(700));
        assert_eq!(vm.tick(700), Some(VmAction::Stop));

        let mut held = up(WarmWindow::For(MINUTE));
        held.hold(1);
        held.let_go(2);
        assert_eq!(held.deadline(), None, "still held once");
    }

    #[test]
    fn a_vm_that_died_is_stopped_until_something_asks_again() {
        let mut vm = up(WarmWindow::For(MINUTE));
        vm.died();
        assert_eq!((vm.holds(), vm.state()), (1, VmState::Stopped));
        assert!(!vm.failed());
        assert_eq!(vm.tick(10 * MINUTE), None, "nothing starts it by itself");
        vm.let_go(10 * MINUTE);
        assert_eq!(vm.hold(11 * MINUTE), Some(VmAction::Start), "asked again");
    }
}
