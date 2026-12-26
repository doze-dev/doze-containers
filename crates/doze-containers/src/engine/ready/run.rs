//! One run's readiness: what it is probed by, what a look found missing, and what is said of it.

use doze_containers_policy::{Going, Millis, Pace, Readiness, ReadyAction, ReadyPhase, Work};
use doze_containers_proto::control::{ReadyAsk, ReadyProbe, ReadyState, ReadyView};
use doze_containers_proto::guest::LISTENING_MOST;
use doze_runspec::HealthConfig;

use crate::engine::listening::Heard;
use crate::logs::Position;

/// The readiness clock begins here, so that a run taken over from a daemon before this one can have begun before
/// this daemon did.
pub(super) const CLOCK_FROM: Millis = 1 << 40;

/// The readiness clock: monotonic, and still while the Mac sleeps (a lid closed on a starting database does not use
/// up its bound).
pub(super) fn clock() -> Millis {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    let mono = START
        .get_or_init(std::time::Instant::now)
        .elapsed()
        .as_millis();
    CLOCK_FROM.saturating_add(Millis::try_from(mono).unwrap_or(CLOCK_FROM))
}

/// What a run is probed by.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) enum By {
    /// Nothing: a process that runs is ready (it publishes no TCP port, or the agent cannot say what listens).
    #[default]
    Running,
    /// One of these ports at least listens, on an address its published port reaches: what a container that names no
    /// probe is judged by. An image often exposes a port it does not open.
    AnyPort(Vec<u16>),
    /// Each of these ports listens (`port`, asked for).
    Ports(Vec<u16>),
    /// The health check's command exits 0.
    Health(HealthConfig),
    /// A command exits 0.
    Exec(Vec<String>),
    /// `GET path` on the port answers 2xx or 3xx.
    Http { port: u16, path: String },
    /// A line of this run's output has the text. `from` is what has been read of the log; `since` leaves out an
    /// earlier run's lines (nanoseconds since the epoch) when where this run's begin is not known.
    Log {
        text: String,
        from: Position,
        since: u64,
    },
}

impl By {
    fn words(&self) -> String {
        plain(&match self {
            Self::Running => "running".to_owned(),
            Self::AnyPort(ports) => ports_said(ports, "or"),
            Self::Ports(ports) => ports_said(ports, "and"),
            Self::Health(_) => ReadyProbe::Health.words(),
            Self::Exec(argv) => ReadyProbe::Exec(argv.clone()).words(),
            Self::Http { port, path } => format!("http :{port}{path}"),
            Self::Log { text, .. } => ReadyProbe::Log(text.clone()).words(),
        })
    }

    fn pace(&self) -> Pace {
        match self {
            Self::Running | Self::AnyPort(_) | Self::Ports(_) | Self::Log { .. } => Pace::LOOK,
            Self::Health(_) | Self::Exec(_) | Self::Http { .. } => Pace::RUN,
        }
    }
}

/// `port 80`, `ports 80 and 443`, `port 80, 443 or 8080`.
fn ports_said(ports: &[u16], joined: &str) -> String {
    let list: Vec<String> = ports.iter().map(u16::to_string).collect();
    let noun = if ports.len() == 1 || joined == "or" {
        "port"
    } else {
        "ports"
    };
    match list.split_last() {
        Some((last, before)) if !before.is_empty() => {
            format!("{noun} {} {joined} {last}", before.join(", "))
        }
        _ => format!("{noun} {}", list.concat()),
    }
}

/// Whether `port` is past the end of a list the agent cut at its most (it says the lowest): nothing is known of it.
fn beyond(port: u16, heard: &Heard) -> bool {
    heard.open.len() >= LISTENING_MOST && heard.open.last().is_some_and(|last| port > *last)
}

/// What of `ports` is not there in what the container was heard to listen on; `None`: nothing.
fn missing(ports: &[u16], heard: &Heard) -> Option<String> {
    let absent: Vec<u16> = ports
        .iter()
        .copied()
        .filter(|p| !listens(*p, heard))
        .collect();
    let on_loopback = |p: &u16| heard.loopback.as_ref().is_some_and(|l| l.contains(p));
    if absent.is_empty() {
        return None;
    }
    let does = if absent.len() == 1 { "does" } else { "do" };
    if absent.iter().all(on_loopback) {
        let listens = if absent.len() == 1 {
            "listens"
        } else {
            "listen"
        };
        return Some(format!(
            "{} {listens} on the container's loopback only (have the program listen on 0.0.0.0)",
            ports_said(&absent, "and")
        ));
    }
    Some(format!("{} {does} not listen", ports_said(&absent, "and")))
}

impl By {
    /// Whether it is the same probe, wherever it has got to in the log.
    fn is(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Log { text, .. }, Self::Log { text: theirs, .. }) => text == theirs,
            _ => self == other,
        }
    }

    /// Whether what the container was heard to listen on settles a probe of its ports; `Err` says what is missing. Any
    /// other probe is not settled by it.
    pub(super) fn settled_by(&self, heard: &Heard) -> Result<(), String> {
        let missing = match self {
            Self::AnyPort(ports) if ports.iter().any(|p| listens(*p, heard)) => None,
            Self::AnyPort(ports) | Self::Ports(ports) => missing(ports, heard),
            _ => Some(String::new()),
        };
        missing.map_or(Ok(()), Err)
    }

    /// Whether it is a look at which ports listen.
    pub(super) fn is_of_ports(&self) -> bool {
        matches!(self, Self::AnyPort(_) | Self::Ports(_))
    }
}

/// Whether `port` listens as far as is known: heard open, or past what the agent could say.
pub(super) fn listens(port: u16, heard: &Heard) -> bool {
    heard.open.contains(&port) || beyond(port, heard)
}

/// One run's readiness, kept in its `Runtime`.
#[derive(Debug, Default)]
pub(crate) struct Run {
    pub(super) machine: Readiness,
    pub(super) by: By,
    /// A probe is due or under way: another is not begun beside it.
    pub(super) probing: bool,
    /// This daemon started the run, so how long it took is known.
    watched: bool,
    /// What it has done since the last look, while it is late (`late.rs`).
    pub(super) work: Work,
    /// How a client asked for it to be judged, as this run is.
    pub(super) asked: Option<ReadyAsk>,
    /// Where this run's output begins in the log ([`By::Log`]).
    pub(super) log_from: (Position, u64),
    /// Counts the ways it has been judged: a probe of an earlier one says nothing any more.
    pub(super) chain: u64,
}

impl Run {
    /// A run that began `ago` before now. One with nothing to probe is ready as it begins.
    pub(super) fn begun(by: By, within: Millis, ago: Millis, watched: bool) -> Self {
        let mut machine = Readiness::default();
        let now = clock();
        let _ = machine.began(now.saturating_sub(ago), within, by.pace());
        if matches!(by, By::Running) {
            let _ = machine.passed(now);
        }
        Self {
            machine,
            by,
            probing: false,
            watched,
            work: Work::default(),
            asked: None,
            log_from: (Position::default(), 0),
            chain: 0,
        }
    }

    /// How it was asked to be judged, and where its output begins in the log.
    pub(super) fn asked_as(self, asked: Option<ReadyAsk>, log_from: (Position, u64)) -> Self {
        Self {
            asked,
            log_from,
            ..self
        }
    }

    /// Judges this run by another probe, or with another bound, from now on. A probe is due now if it says so.
    pub(super) fn judged_anew(&mut self, (by, within): (By, Millis)) -> ReadyAction {
        let probe = (!self.by.is(&by)).then(|| by.pace());
        let starting = self.is_starting();
        let action = self.machine.judged_anew(clock(), within, probe);
        if probe.is_some() {
            // One that was settled has its time from now: how long its start took is not known by this probe.
            self.watched &= starting;
            self.by = by;
            if matches!(self.by, By::Running) {
                let _ = self.machine.passed(clock());
                self.probing = false;
                self.chain += 1;
                return ReadyAction::Nothing;
            }
        }
        if matches!(action, ReadyAction::Probe { .. }) {
            self.chain += 1;
            self.probing = true;
        }
        action
    }

    /// Whether this run may still be setting itself up, so that no rule puts it to sleep
    /// ([`Readiness::may_set_up`]).
    pub(crate) fn may_set_up(&self) -> bool {
        self.machine.may_set_up()
    }

    #[cfg(test)]
    pub(crate) fn is_ready(&self) -> bool {
        matches!(self.machine.phase(), ReadyPhase::Ready { .. })
    }

    pub(crate) fn is_starting(&self) -> bool {
        *self.machine.phase() == ReadyPhase::Starting
    }

    /// Whether a probe that is more than a look at its ports has yet to pass: connections wait for it.
    pub(in crate::engine) fn waits_for_probe(&self) -> bool {
        self.is_starting() && !self.by.is_of_ports()
    }

    /// Whether its bound went by before its probe passed.
    pub(super) fn is_late(&self) -> bool {
        matches!(self.machine.phase(), ReadyPhase::NotReady { .. })
    }

    pub(super) fn is_off(&self) -> bool {
        *self.machine.phase() == ReadyPhase::Off
    }

    /// The run is over.
    pub(crate) fn ended(&mut self) {
        let _ = self.machine.ended();
        self.probing = false;
    }

    /// What is left of the time the run was given, in milliseconds, whether or not its probe has passed; 0 once it
    /// is over.
    pub(super) fn bound_left(&self) -> Millis {
        if self.is_off() {
            return 0;
        }
        self.machine.deadline().saturating_sub(clock())
    }

    /// The container was heard to listen: whether that settles a port probe.
    pub(in crate::engine) fn heard(&mut self, heard: &Heard) -> bool {
        let settled =
            self.by.settled_by(heard).is_ok() && self.machine.passed(clock()) == ReadyAction::Tell;
        // Whichever look found it, the probe that was due next is not made.
        self.probing &= !settled;
        settled
    }

    pub(super) fn view(&self) -> Option<ReadyView> {
        let within_ms = self.machine.within();
        let (state, took_ms, why) = match self.machine.phase() {
            ReadyPhase::Off => return None,
            ReadyPhase::Starting => (ReadyState::Starting, None, None),
            ReadyPhase::Ready { took } => (ReadyState::Ready, self.watched.then_some(*took), None),
            ReadyPhase::NotReady { missing, going } => {
                let why = late(within_ms, missing, *going);
                (ReadyState::NotReady, None, Some(why))
            }
        };
        Some(ReadyView {
            state,
            probe: self.by.words(),
            within_ms,
            took_ms,
            why,
            setting_up: state == ReadyState::NotReady && self.may_set_up(),
        })
    }
}

/// `text` as it may be shown in a log and in a list: a line break or a tab is a space, and every other control
/// character is dropped. A probe's words are a program's output or a label's, and either may hold a terminal's codes.
pub(super) fn plain(text: &str) -> String {
    let shown = |c: char| match c {
        '\n' | '\r' | '\t' => Some(' '),
        c if c.is_control() => None,
        c => Some(c),
    };
    text.chars().filter_map(shown).collect()
}

/// Why a run is not ready, in a sentence; and why it is kept awake, once that is for the work it does.
fn late(within_ms: Millis, missing: &str, going: Going) -> String {
    let within = if within_ms.is_multiple_of(1000) {
        format!("{} s", within_ms / 1000)
    } else {
        format!("{within_ms} ms")
    };
    let kept = match going {
        Going::Working => "; still at work after an hour, so it is kept awake",
        Going::Early | Going::Quiet => "",
    };
    format!("not ready within {within}: {missing}{kept}")
}

#[cfg(test)]
mod tests {
    use super::{By, Going, Heard, late, missing};

    /// The default asks for one of its ports, `port` for each; and the words of the two differ.
    #[test]
    fn any_port_settles_the_default_and_every_port_the_probe_that_asks_for_them() {
        let all = vec![80, 443, 8080];
        for (open, any, each) in [
            (&[][..], false, false),
            (&[22][..], false, false),
            (&[443][..], true, false),
            (&[80, 443][..], true, false),
            (&[22, 80, 443, 8080][..], true, true),
        ] {
            let heard = Heard::open(open.to_vec());
            assert_eq!(By::AnyPort(all.clone()).settled_by(&heard).is_ok(), any);
            assert_eq!(By::Ports(all.clone()).settled_by(&heard).is_ok(), each);
            assert!(By::Exec(Vec::new()).settled_by(&heard).is_err());
        }
        let none = Heard::default();
        assert_eq!(By::AnyPort(all.clone()).words(), "port 80, 443 or 8080");
        assert_eq!(By::Ports(all.clone()).words(), "ports 80, 443 and 8080");
        let why = "ports 80, 443 and 8080 do not listen";
        assert_eq!(By::AnyPort(all).settled_by(&none).unwrap_err(), why);
        assert_eq!(By::AnyPort(vec![80]).words(), "port 80");
    }

    #[test]
    fn what_is_missing_names_the_ports_and_the_loopback() {
        let heard = |open: &[u16], loopback: Option<&[u16]>| Heard {
            open: open.to_vec(),
            loopback: loopback.map(<[u16]>::to_vec),
        };
        assert_eq!(missing(&[80], &heard(&[80, 443], None)), None);
        assert_eq!(
            missing(&[80], &heard(&[], None)).unwrap(),
            "port 80 does not listen"
        );
        assert_eq!(
            missing(&[80, 443], &heard(&[], Some(&[80]))).unwrap(),
            "ports 80 and 443 do not listen"
        );
        assert_eq!(
            missing(&[80, 443], &heard(&[443], Some(&[80]))).unwrap(),
            "port 80 listens on the container's loopback only (have the program listen on 0.0.0.0)"
        );
        for going in [Going::Early, Going::Quiet] {
            assert_eq!(late(90_000, "x", going), "not ready within 90 s: x");
            assert_eq!(late(1_500, "x", going), "not ready within 1500 ms: x");
        }
        assert_eq!(
            late(90_000, "x", Going::Working),
            "not ready within 90 s: x; still at work after an hour, so it is kept awake"
        );
    }
}
