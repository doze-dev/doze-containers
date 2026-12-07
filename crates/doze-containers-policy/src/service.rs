use crate::Millis;

/// Whether a service sleeps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SleepRule {
    /// Never: a database someone keeps using.
    Never,
    /// After this long with no connection and no activity.
    After(Millis),
}

/// One service's settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ServiceConfig {
    /// When it sleeps.
    pub sleep: SleepRule,
    /// How long it stays frozen (resumable in milliseconds) before it is stopped. Zero skips the freeze.
    pub hot_hold: Millis,
    /// How long a wake may take before the person is shown that it is waking.
    pub feedback_after: Millis,
}

impl Default for ServiceConfig {
    fn default() -> Self {
        Self {
            sleep: SleepRule::After(5 * crate::MINUTE),
            hot_hold: 30 * crate::SECOND,
            feedback_after: crate::SECOND,
        }
    }
}

/// Where a service is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceState {
    /// Stopped; a connection wakes it.
    Asleep,
    /// Starting from stopped.
    Waking,
    /// Running.
    Awake,
    /// Its processes are frozen in memory: a connection resumes it at once.
    Frozen,
}

/// What the engine must do now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceAction {
    /// Start the container, then call [`Service::started`] or [`Service::start_failed`].
    Start,
    /// Freeze its cgroup.
    Freeze,
    /// Thaw its cgroup; connections may flow as soon as this returns.
    Thaw,
    /// Stop the container.
    Stop,
    /// The wake is taking long: show the person that it is waking.
    ShowWaking,
    /// Fail the connections that were waiting: the start did not work.
    RefuseWaiting,
}

/// One sleepable service, as a machine fed events.
#[derive(Debug, Clone)]
pub struct Service {
    config: ServiceConfig,
    state: ServiceState,
    connections: u32,
    last_activity: Millis,
    /// When the current state began.
    since: Millis,
    feedback_shown: bool,
}

impl Service {
    /// A service that is asleep.
    #[must_use]
    pub fn new(config: ServiceConfig) -> Self {
        Self {
            config,
            state: ServiceState::Asleep,
            connections: 0,
            last_activity: 0,
            since: 0,
            feedback_shown: false,
        }
    }

    /// Where it is.
    #[must_use]
    pub fn state(&self) -> ServiceState {
        self.state
    }

    /// Open connections, counting those waiting for it to wake.
    #[must_use]
    pub fn connections(&self) -> u32 {
        self.connections
    }

    /// When its idle clock started, while that clock runs: it is awake, nothing is connected and its rule ends.
    /// It sleeps (freezes first) at this plus its rule's idle time, unless it is used.
    #[must_use]
    pub fn idle_since(&self) -> Option<Millis> {
        let ends = matches!(self.config.sleep, SleepRule::After(_));
        (self.state == ServiceState::Awake && self.connections == 0 && ends)
            .then_some(self.last_activity)
    }

    /// Whether it needs the VM up: everything but asleep.
    #[must_use]
    pub fn needs_vm(&self) -> bool {
        self.state != ServiceState::Asleep
    }

    fn enter(&mut self, state: ServiceState, now: Millis) {
        self.state = state;
        self.since = now;
        self.feedback_shown = false;
    }

    /// A connection arrived (or the person asked for the service to be up).
    pub fn connection_opened(&mut self, now: Millis) -> Option<ServiceAction> {
        self.connections = self.connections.saturating_add(1);
        self.use_now(now)
    }

    /// A connection ended.
    pub fn connection_closed(&mut self, now: Millis) -> Option<ServiceAction> {
        self.connections = self.connections.saturating_sub(1);
        self.last_activity = self.last_activity.max(now);
        self.tick(now)
    }

    /// Something used the service without a connection the engine can count (an exec, a log follow).
    pub fn activity(&mut self, now: Millis) -> Option<ServiceAction> {
        self.use_now(now)
    }

    fn use_now(&mut self, now: Millis) -> Option<ServiceAction> {
        self.last_activity = self.last_activity.max(now);
        match self.state {
            ServiceState::Asleep => {
                self.enter(ServiceState::Waking, now);
                Some(ServiceAction::Start)
            }
            ServiceState::Frozen => {
                self.enter(ServiceState::Awake, now);
                Some(ServiceAction::Thaw)
            }
            ServiceState::Waking | ServiceState::Awake => None,
        }
    }

    /// The start asked for has finished: waiting connections may flow.
    pub fn started(&mut self, now: Millis) -> Option<ServiceAction> {
        if self.state == ServiceState::Waking {
            self.enter(ServiceState::Awake, now);
            self.last_activity = self.last_activity.max(now);
        }
        None
    }

    /// The start asked for did not work. Nothing is retried: the next connection tries again.
    pub fn start_failed(&mut self, now: Millis) -> Option<ServiceAction> {
        if self.state != ServiceState::Waking {
            return None;
        }
        self.enter(ServiceState::Asleep, now);
        let waiting = std::mem::take(&mut self.connections) > 0;
        waiting.then_some(ServiceAction::RefuseWaiting)
    }

    /// The container exited by itself or was stopped by the person. Its connections are gone with it.
    pub fn exited(&mut self, now: Millis) {
        self.connections = 0;
        self.enter(ServiceState::Asleep, now);
    }

    /// The setting changed.
    pub fn set_config(&mut self, config: ServiceConfig, now: Millis) -> Option<ServiceAction> {
        self.config = config;
        self.tick(now)
    }

    /// When [`Service::tick`] next has something to say, or `None` if only an event can change things.
    #[must_use]
    pub fn deadline(&self) -> Option<Millis> {
        match (self.state, self.config.sleep) {
            (ServiceState::Waking, _) if !self.feedback_shown && self.connections > 0 => {
                Some(self.since.saturating_add(self.config.feedback_after))
            }
            (ServiceState::Awake, SleepRule::After(idle)) if self.connections == 0 => {
                Some(self.last_activity.saturating_add(idle))
            }
            (ServiceState::Frozen, _) => Some(self.since.saturating_add(self.config.hot_hold)),
            _ => None,
        }
    }

    /// The clock has moved. Call at [`Service::deadline`], or more often.
    pub fn tick(&mut self, now: Millis) -> Option<ServiceAction> {
        if self.deadline().is_none_or(|at| now < at) {
            return None;
        }
        match self.state {
            ServiceState::Waking => {
                self.feedback_shown = true;
                Some(ServiceAction::ShowWaking)
            }
            ServiceState::Awake if self.config.hot_hold == 0 => {
                self.enter(ServiceState::Asleep, now);
                Some(ServiceAction::Stop)
            }
            ServiceState::Awake => {
                self.enter(ServiceState::Frozen, now);
                Some(ServiceAction::Freeze)
            }
            ServiceState::Frozen => {
                self.enter(ServiceState::Asleep, now);
                Some(ServiceAction::Stop)
            }
            ServiceState::Asleep => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{MINUTE, SECOND};

    fn config() -> ServiceConfig {
        ServiceConfig {
            sleep: SleepRule::After(5 * MINUTE),
            hot_hold: 30 * SECOND,
            feedback_after: SECOND,
        }
    }

    fn awake() -> Service {
        let mut s = Service::new(config());
        assert_eq!(s.connection_opened(0), Some(ServiceAction::Start));
        assert_eq!(s.started(0), None);
        s
    }

    #[test]
    fn the_whole_ladder() {
        let mut s = awake();
        assert_eq!(s.tick(60 * MINUTE), None, "a connection is open");
        assert_eq!(s.connection_closed(1000), None);
        assert_eq!(s.deadline(), Some(1000 + 5 * MINUTE));
        assert_eq!(s.tick(1000 + 5 * MINUTE), Some(ServiceAction::Freeze));
        assert!(s.needs_vm(), "frozen is still in the VM's memory");
        let frozen_at = 1000 + 5 * MINUTE;
        assert_eq!(s.tick(frozen_at + 30 * SECOND - 1), None);
        assert_eq!(s.tick(frozen_at + 30 * SECOND), Some(ServiceAction::Stop));
        assert_eq!(s.state(), ServiceState::Asleep);
        assert!(!s.needs_vm());
        assert_eq!(s.deadline(), None);
    }

    #[test]
    fn the_idle_clock_is_told_only_while_it_runs() {
        let mut s = awake();
        assert_eq!(s.idle_since(), None, "a connection is open");
        s.connection_closed(1000);
        assert_eq!(s.idle_since(), Some(1000));
        s.activity(2000);
        assert_eq!(s.idle_since(), Some(2000), "a use starts it again");
        s.tick(2000 + 5 * MINUTE);
        assert_eq!(
            s.idle_since(),
            None,
            "frozen: its own clock is the freeze's"
        );
        let mut never = Service::new(ServiceConfig {
            sleep: SleepRule::Never,
            ..config()
        });
        never.activity(0);
        never.started(0);
        assert_eq!(
            never.idle_since(),
            None,
            "a rule that never ends has no clock"
        );
    }

    #[test]
    fn a_quick_return_thaws() {
        let mut s = awake();
        s.connection_closed(0);
        s.tick(5 * MINUTE);
        assert_eq!(
            s.connection_opened(5 * MINUTE + 3 * SECOND),
            Some(ServiceAction::Thaw)
        );
        assert_eq!(s.state(), ServiceState::Awake);
    }

    #[test]
    fn never_means_never() {
        let mut s = Service::new(ServiceConfig {
            sleep: SleepRule::Never,
            ..config()
        });
        s.connection_opened(0);
        s.started(100);
        s.connection_closed(200);
        assert_eq!(s.deadline(), None);
        assert_eq!(s.tick(u64::MAX), None);
    }

    #[test]
    fn no_hot_hold_stops_straight_away() {
        let mut s = Service::new(ServiceConfig {
            hot_hold: 0,
            ..config()
        });
        s.connection_opened(0);
        s.started(100);
        s.connection_closed(200);
        assert_eq!(s.tick(200 + 5 * MINUTE), Some(ServiceAction::Stop));
    }

    #[test]
    fn a_slow_wake_is_shown_once() {
        let mut s = Service::new(config());
        s.connection_opened(0);
        assert_eq!(s.tick(999), None);
        assert_eq!(s.tick(1000), Some(ServiceAction::ShowWaking));
        assert_eq!(s.tick(5000), None);
        assert_eq!(s.deadline(), None);
        s.started(6000);
        assert_eq!(s.state(), ServiceState::Awake);
    }

    #[test]
    fn a_failed_start_refuses_those_waiting_and_does_not_retry() {
        let mut s = Service::new(config());
        s.connection_opened(0);
        s.connection_opened(10);
        assert_eq!(s.start_failed(500), Some(ServiceAction::RefuseWaiting));
        assert_eq!((s.state(), s.connections()), (ServiceState::Asleep, 0));
        assert_eq!(s.tick(10 * MINUTE), None);
        assert_eq!(
            s.connection_opened(11 * MINUTE),
            Some(ServiceAction::Start),
            "the next connection tries again"
        );
    }

    #[test]
    fn activity_without_a_connection_keeps_it_awake() {
        let mut s = awake();
        s.connection_closed(0);
        assert_eq!(s.activity(4 * MINUTE), None);
        assert_eq!(s.tick(5 * MINUTE), None);
        assert_eq!(s.tick(9 * MINUTE), Some(ServiceAction::Freeze));
    }

    #[test]
    fn an_exit_drops_everything() {
        let mut s = awake();
        s.exited(500);
        assert_eq!((s.state(), s.connections()), (ServiceState::Asleep, 0));
    }
}
