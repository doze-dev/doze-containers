//! When a woken neighbour is back: when what was made to use it may run. Its process running is not enough, nor its port:
//! Postgres takes connections before it can answer them ("the database system is starting up"), and a program that asks
//! once at its start ends there. So a neighbour is waited for, [`NEIGHBOUR_PATIENCE`] in all, until
//!
//! - it listens where it did before it slept ([`Awaited`]);
//! - the readiness probe it names, if any, has passed (`dev.doze.ready`);
//! - its health check, if it was passing before it slept, passes: run here at once and again, for the check's own pace
//!   (30 s unless said) is no use to somebody who waits. One that was failing is not asked. A use whose container is not
//!   known to need the neighbour (by its labels) gives the check a moment only: it may be asking that very container,
//!   which is not up before the use is served. What does need it waits on.

use std::sync::{Arc, PoisonError};
use std::time::{Duration, Instant};

use doze_containers_proto::ErrorCode;
use doze_fs::fs::Fs;
use doze_runspec::{Health, HealthStatus, Protocol};

use super::super::{Engine, Inner, Runtime, listening};

/// How long a use waits for a woken neighbour to be back.
const NEIGHBOUR_PATIENCE: Duration = Duration::from_secs(10);
/// How long what may never come is waited for once the rest is there.
const PERHAPS_PATIENCE: Duration = Duration::from_secs(1);
/// Between two looks.
const LOOK_EVERY: Duration = Duration::from_millis(20);
/// The ports Linux gives a program that asks for any (`net.ipv4.ip_local_port_range`, as it is unless changed).
const ANY_PORT: std::ops::RangeInclusive<u16> = 32_768..=60_999;

/// What a container that is put to sleep was, for whoever waits for it after its wake: kept until somebody has.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct Returning {
    /// The TCP ports it listened on.
    ports: Vec<u16>,
    /// How long its health check is waited for, if it is.
    check: Option<Duration>,
    /// How far the wait for a run is: the others wait for whoever waits already, and do not begin the whole time again.
    /// In another run (it was started again meanwhile) nobody waits yet.
    wait: Option<(u64, Wait)>,
    /// Not known: this daemon did not put it to sleep.
    unknown: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Wait {
    /// Somebody waits for it to listen, and for its readiness probe.
    Listens,
    /// Somebody waits for its health check.
    Checks,
    /// The check did not pass in the moment it got from uses that are not known to need it. One that does waits on.
    Late,
}

/// Notes that a sleeper which this daemon did not put to sleep (it slept already when the daemon started) was something:
/// what it says of itself stands in, the ports it declares and its health check, but none of it was ever seen to come true,
/// so it gets a moment only.
pub(super) fn unknown<F: Fs>(inner: &mut Inner<F>, id: &str) {
    if inner.store.containers.get(id).is_some_and(|c| c.asleep) {
        let runtime = inner.runtime.entry(id.to_owned()).or_default();
        runtime.returning.get_or_insert_with(|| Returning {
            check: Some(PERHAPS_PATIENCE),
            unknown: true,
            ..Returning::default()
        });
    }
}

impl Returning {
    /// What `runtime` is as it is put to sleep. One that slept again before it was back is what it was before.
    pub(crate) fn of(runtime: &Runtime) -> Self {
        let heard = runtime.listening.as_ref().map(|(h, _)| h.open.clone());
        let ports = heard.unwrap_or_default();
        let before = runtime.returning.clone().unwrap_or_default();
        Self {
            ports: if ports.is_empty() {
                before.ports
            } else {
                ports
            },
            check: runtime.health.as_ref().and_then(check_for).or(before.check),
            wait: None,
            unknown: false,
        }
    }
}

/// A check that has not been made yet (its interval is longer than the container was up) may be broken.
fn check_for(health: &Health) -> Option<Duration> {
    match health.status() {
        HealthStatus::Healthy => Some(NEIGHBOUR_PATIENCE),
        HealthStatus::Starting if health.failing_streak() == 0 => Some(PERHAPS_PATIENCE),
        _ => None,
    }
}

/// The ports a woken neighbour is waited for on: those it was heard to listen on before it slept.
#[derive(Debug, PartialEq, Eq)]
struct Awaited {
    /// Those that come back.
    sure: Vec<u16>,
    /// Those that may have been the kernel's choice (a program listening on port 0: a worker's, a debugger's), and are
    /// then another number in each run. Nobody can have been told such a port, but a fixed one can look the same
    /// (gRPC's 50051): they get a moment after the others.
    perhaps: Vec<u16>,
}

impl Awaited {
    fn of(heard: &[u16], declared: &[u16]) -> Self {
        let any = |p: &u16| ANY_PORT.contains(p) && !declared.contains(p);
        let (perhaps, sure): (Vec<u16>, Vec<u16>) = heard.iter().copied().partition(any);
        if sure.is_empty() {
            // With nothing else to go by they are waited for as any other.
            return Self {
                sure: perhaps,
                perhaps: sure,
            };
        }
        Self { sure, perhaps }
    }
}

impl<F: Fs> Engine<F> {
    /// Waits until `id`, which was woken, is back; the log says what was still missing when patience ran out. `false` if
    /// only a moment was given to its health check, for it is not known to be `needed`, and it has not passed.
    pub(super) fn wait_back(self: &Arc<Self>, id: &str, needed: bool) -> bool {
        let until = Instant::now() + NEIGHBOUR_PATIENCE;
        let (returning, generation) = match self.turn_to_wait(id, needed, until) {
            Ok(turn) => turn,
            Err(back) => return back,
        };
        let run = (id, generation);
        if returning.unknown {
            self.listens_at_all(run);
        }
        let mut late = false;
        let back = self
            .listens_again(run, &returning.ports, until)
            .and_then(|()| self.probe_passed(run, until))
            .and_then(|()| {
                let Some(most) = returning.check else {
                    return Ok(());
                };
                self.wait_is(run, Wait::Checks);
                let moment = if needed {
                    most
                } else {
                    most.min(PERHAPS_PATIENCE)
                };
                let passed = self.passes_its_check(run, until.min(Instant::now() + moment));
                late = passed.is_err() && moment < most;
                passed
            });
        if late {
            self.wait_is(run, Wait::Late);
            return false;
        }
        if let Err(missing) = back {
            eprintln!("{id} was woken and is waited for no longer: {missing}");
        }
        // Whoever comes next does not wait for what did not come.
        let mut inner = self.lock();
        if let Some(runtime) = inner.runtime.get_mut(id)
            && runtime.generation == generation
        {
            runtime.returning = None;
            self.changed.notify_all();
        }
        true
    }

    /// Takes on the wait for `id`: what it was, and its run. Not while somebody else has it (the use of one connection asks
    /// twice when its wake takes long, `ports.rs`, the second time a second later): they are waited for, and `Err` says as
    /// [`Engine::wait_back`] does what came of it.
    fn turn_to_wait(
        &self,
        id: &str,
        needed: bool,
        until: Instant,
    ) -> Result<(Returning, u64), bool> {
        let mut checked_until = None;
        let mut inner = self.lock();
        loop {
            // One that sleeps (its wake failed) is kept as it is noted, for its next wake.
            if inner.store.containers.get(id).is_none_or(|c| c.asleep) {
                return Err(true);
            }
            let runtime = inner.runtime.get_mut(id).ok_or(true)?;
            let (generation, runs) = (runtime.generation, runtime.ticket.is_some());
            let healthy =
                runtime.health.as_ref().map(Health::status) == Some(HealthStatus::Healthy);
            let returning = runtime.returning.as_mut().ok_or(true)?;
            let now = Instant::now();
            let last = match returning.wait.filter(|(run, _)| *run == generation) {
                Some((_, Wait::Late)) if !needed => {
                    if healthy {
                        // It passed at its own time.
                        runtime.returning = None;
                    }
                    return Err(healthy);
                }
                None | Some((_, Wait::Late)) => {
                    returning.wait = Some((generation, Wait::Listens));
                    return Ok((returning.clone(), generation));
                }
                Some((_, Wait::Checks)) if !needed => {
                    until.min(*checked_until.get_or_insert(now + PERHAPS_PATIENCE))
                }
                Some(_) => until,
            };
            if !runs || now >= last {
                return Err(!runs || needed);
            }
            let wait = returning.wait;
            let same = |inner: &mut Inner<F>| {
                let runtime = inner.runtime.get(id).filter(|r| r.ticket.is_some());
                runtime.and_then(|r| r.returning.as_ref()).map(|r| r.wait) == Some(wait)
            };
            inner = self
                .changed
                .wait_timeout_while(inner, last - now, same)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }

    /// Says how far the wait for that run is.
    fn wait_is(&self, (id, generation): (&str, u64), wait: Wait) {
        let mut inner = self.lock();
        if let Some(runtime) = inner.runtime.get_mut(id)
            && let Some(returning) = runtime.returning.as_mut()
            && runtime.generation == generation
        {
            returning.wait = Some((generation, wait));
            self.changed.notify_all();
        }
    }

    /// Whether that run of the container still goes on.
    fn goes_on(&self, (id, generation): (&str, u64)) -> bool {
        let inner = self.lock();
        let runtime = inner.runtime.get(id);
        runtime.is_some_and(|r| r.generation == generation && r.ticket.is_some())
    }

    /// The TCP ports `id` says it serves: exposed by its image or itself, or published.
    fn declared(&self, id: &str) -> Vec<u16> {
        let mut ports = self.exposed(id, Protocol::Tcp);
        let inner = self.lock();
        let bound = inner.runtime.get(id).map(|r| r.bound.as_slice());
        let published = bound.unwrap_or_default().iter();
        ports.extend(
            published
                .filter(|p| p.protocol == Protocol::Tcp)
                .map(|p| p.container_port),
        );
        ports
    }

    /// Waits a moment for a container that declares ports to listen on one of them.
    fn listens_at_all(&self, run: (&str, u64)) {
        let declared = self.declared(run.0);
        let until = Instant::now() + PERHAPS_PATIENCE;
        while !declared.is_empty() && self.goes_on(run) && Instant::now() < until {
            let agent = self.lock().agent.clone();
            match agent.and_then(|a| listening::ask(&*a, run.0)) {
                Some(heard) if !heard.open.iter().any(|p| declared.contains(p)) => {
                    std::thread::sleep(LOOK_EVERY);
                }
                _ => return,
            }
        }
    }

    fn listens_again(&self, run: (&str, u64), ports: &[u16], until: Instant) -> Result<(), String> {
        let awaited = Awaited::of(ports, &self.declared(run.0));
        let mut rest_until = None;
        while !awaited.sure.is_empty() && self.goes_on(run) {
            let agent = self.lock().agent.clone();
            let Some(heard) = agent.and_then(|a| listening::ask(&*a, run.0)) else {
                break;
            };
            let missing = |ports: &[u16]| -> Vec<u16> {
                let absent = ports.iter().filter(|p| !heard.open.contains(p));
                absent.copied().collect()
            };
            let (sure, perhaps) = (missing(&awaited.sure), missing(&awaited.perhaps));
            let now = Instant::now();
            if sure.is_empty() {
                let rest_until = *rest_until.get_or_insert(now + PERHAPS_PATIENCE);
                if perhaps.is_empty() || now >= rest_until {
                    break;
                }
            }
            if now >= until {
                return Err(format!("it does not listen on {sure:?} again"));
            }
            std::thread::sleep(LOOK_EVERY);
        }
        Ok(())
    }

    /// Waits for the readiness probe the run names, which goes on by itself.
    fn probe_passed(&self, (id, generation): (&str, u64), until: Instant) -> Result<(), String> {
        let mut inner = self.lock();
        while inner.runtime.get(id).is_some_and(|r| {
            r.generation == generation && r.ticket.is_some() && r.ready.waits_for_probe()
        }) {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err("its readiness probe has not passed".to_owned());
            }
            inner = self
                .changed
                .wait_timeout(inner, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        Ok(())
    }

    fn passes_its_check(self: &Arc<Self>, run: (&str, u64), until: Instant) -> Result<(), String> {
        let (id, generation) = run;
        let check = self.health_of(id).map(|h| h.config().clone());
        let Some(check) = check else {
            return Ok(());
        };
        while self.goes_on(run) {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err("its health check does not pass".to_owned());
            }
            match self.probed(id, generation, &check.argv, check.timeout.min(left)) {
                Ok((Some(0), _)) => break,
                // Asked at its own time just now.
                Err(why) if why.code != ErrorCode::InUse => break,
                _ => std::thread::sleep(LOOK_EVERY),
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::Awaited;

    /// Heard before, declared; and what is waited for: surely, for a moment after those.
    type Row<'a> = (&'a [u16], &'a [u16], &'a [u16], &'a [u16]);

    #[test]
    fn the_ports_a_woken_neighbour_is_waited_for() {
        let table: [Row<'_>; 6] = [
            (&[], &[5432], &[], &[]),
            (&[5432], &[5432], &[5432], &[]),
            // Not declared, and no port the kernel gives out: somebody chose it.
            (&[3000, 9229], &[3000], &[3000, 9229], &[]),
            (&[5432, 41_873], &[5432], &[5432], &[41_873]),
            (&[3000, 50_051], &[3000, 50_051], &[3000, 50_051], &[]),
            // Nothing else to go by.
            (&[50_051], &[], &[50_051], &[]),
        ];
        for (heard, declared, sure, perhaps) in table {
            let expected = Awaited {
                sure: sure.to_vec(),
                perhaps: perhaps.to_vec(),
            };
            assert_eq!(
                Awaited::of(heard, declared),
                expected,
                "{heard:?}, {declared:?}"
            );
        }
    }
}
