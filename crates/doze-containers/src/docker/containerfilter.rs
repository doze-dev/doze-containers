//! Which containers `GET /containers/json` lists: each of Docker's filters applied, and any other refused in
//! Docker's words. A filter passed over widens the answer, and what reads it removes too much:
//! `docker ps -aq --filter network=x | xargs docker rm -f` removed every container.

use doze_dockerapi::{ApiError, Filters};
use doze_fs::fs::Fs;
use doze_runspec::{Mount, NetworkMode};

use super::create::labels;
use super::{api_error, inspect};
use crate::engine::Engine;
use crate::state::ContainerRecord;

/// Moby's filters for a container list (`acceptedPsFilterTags`).
const TAKEN: [&str; 15] = [
    "ancestor",
    "before",
    "exited",
    "expose",
    "health",
    "id",
    "is-task",
    "isolation",
    "label",
    "name",
    "network",
    "publish",
    "since",
    "status",
    "volume",
];
const STATES: [&str; 7] = [
    "created",
    "restarting",
    "running",
    "removing",
    "paused",
    "exited",
    "dead",
];
const HEALTH: [&str; 4] = ["starting", "healthy", "unhealthy", "none"];

/// `publish=` and `expose=`: a port or a range of them, `tcp` unless it says otherwise.
#[derive(Debug, PartialEq, Eq)]
struct Ports {
    from: u16,
    to: u16,
    protocol: String,
}

impl Ports {
    fn read(key: &str, value: &str) -> Result<Self, ApiError> {
        let (range, protocol) = value.split_once('/').unwrap_or((value, "tcp"));
        let (from, to) = range.split_once('-').unwrap_or((range, range));
        match (from.parse(), to.parse()) {
            (Ok(from), Ok(to)) if from <= to => Ok(Self {
                from,
                to,
                protocol: protocol.to_owned(),
            }),
            _ => Err(ApiError::bad_request(format!(
                "invalid filter '{key}={value}'"
            ))),
        }
    }

    fn holds(&self, port: u16, protocol: &str) -> bool {
        (self.from..=self.to).contains(&port) && self.protocol == protocol
    }
}

/// The filters of a container list, read.
pub(super) struct ContainerFilter<'a> {
    filters: &'a Filters,
    publish: Vec<Ports>,
    expose: Vec<Ports>,
    /// Made before this container, and after that one (unix ms).
    before_ms: Option<u64>,
    since_ms: Option<u64>,
}

impl<'a> ContainerFilter<'a> {
    pub(super) fn read<F: Fs>(engine: &Engine<F>, filters: &'a Filters) -> Result<Self, ApiError> {
        let invalid = |what: String| ApiError::bad_request(format!("invalid filter '{what}'"));
        if let Some(other) = filters.keys().find(|k| !TAKEN.contains(k)) {
            return Err(invalid(other.to_owned()));
        }
        for (key, allowed) in [("status", &STATES[..]), ("health", &HEALTH[..])] {
            if let Some(v) = filters
                .get(key)
                .iter()
                .find(|v| !allowed.contains(&v.as_str()))
            {
                return Err(invalid(format!("{key}={v}")));
            }
        }
        if let Some(v) = filters
            .get("exited")
            .iter()
            .find(|v| v.parse::<i32>().is_err())
        {
            return Err(invalid(format!("exited={v}")));
        }
        let ports = |key: &str| {
            filters
                .get(key)
                .iter()
                .map(|v| Ports::read(key, v))
                .collect::<Result<Vec<_>, _>>()
        };
        let made = |key: &str| {
            filters
                .get(key)
                .first()
                .map(|name| {
                    engine
                        .inspect(name)
                        .map(|c| c.created_ms)
                        .map_err(api_error)
                })
                .transpose()
        };
        Ok(Self {
            publish: ports("publish")?,
            expose: ports("expose")?,
            before_ms: made("before")?,
            since_ms: made("since")?,
            filters,
        })
    }

    /// Whether the list is asked for by state, which looks at the stopped ones too.
    pub(super) fn by_status(&self) -> bool {
        self.filters.contains("status")
    }

    pub(super) fn keeps<F: Fs>(&self, engine: &Engine<F>, c: &ContainerRecord) -> bool {
        let filters = self.filters;
        let word = inspect::state_word(c);
        let any = |key: &str, fits: &dyn Fn(&str) -> bool| {
            let values = filters.get(key);
            values.is_empty() || values.iter().any(|v| fits(v))
        };
        filters.exact_match("status", word)
            && named(filters.get("name"), &c.name)
            && any("id", &|p| c.id.starts_with(p))
            && filters.match_kv_list("label", &labels(c))
            && any("ancestor", &|a| {
                a == c.image || c.image.starts_with(&format!("{a}:"))
            })
            && any("exited", &|code| {
                word == "exited" && c.exit_code.is_some_and(|e| e.to_string() == code)
            })
            && any("volume", &|v| mounts(c, v))
            && any("network", &|n| on_network(engine, c, n))
            && any("health", &|h| {
                let health = engine.health_of(&c.id);
                health.as_ref().map_or("none", |x| x.status().as_str()) == h
            })
            && any("is-task", &|v| v == "false")
            && any("isolation", &|v| v == "default")
            && self.before_ms.is_none_or(|at| c.created_ms < at)
            && self.since_ms.is_none_or(|at| c.created_ms > at)
            && self.ports_fit(engine, c)
    }

    fn ports_fit<F: Fs>(&self, engine: &Engine<F>, c: &ContainerRecord) -> bool {
        if self.publish.is_empty() && self.expose.is_empty() {
            return true;
        }
        // A sleeper is on no network: the ports it holds on this machine are in its record.
        let published = if c.asleep {
            c.bound.clone()
        } else {
            engine.net_of(&c.id).1
        };
        let on_host = |want: &Ports| {
            published
                .iter()
                .any(|p| want.holds(p.host_port, p.protocol.as_str()))
        };
        let exposed = |want: &Ports| {
            published
                .iter()
                .any(|p| want.holds(p.container_port, p.protocol.as_str()))
                || exposed_by(engine, c).iter().any(|spec| {
                    let (port, protocol) = spec.split_once('/').unwrap_or((spec, "tcp"));
                    port.parse().is_ok_and(|port| want.holds(port, protocol))
                })
        };
        (self.publish.is_empty() || self.publish.iter().any(on_host))
            && (self.expose.is_empty() || self.expose.iter().any(exposed))
    }
}

/// What the container and its image say it listens on (`80/tcp`).
fn exposed_by<F: Fs>(engine: &Engine<F>, c: &ContainerRecord) -> Vec<String> {
    let image = engine
        .images()
        .into_iter()
        .find(|i| i.digest == c.image_digest)
        .and_then(|i| engine.config_of(&i).ok());
    let of_image = image
        .map(|i| i.config.exposed_ports.keys().cloned().collect::<Vec<_>>())
        .unwrap_or_default();
    c.request.expose.iter().cloned().chain(of_image).collect()
}

/// Whether a volume of this name, or one mounted at this path, is mounted in it.
fn mounts(c: &ContainerRecord, want: &str) -> bool {
    c.request.mounts.iter().any(|m| match m {
        Mount::Volume { name, target, .. } => name.as_deref() == Some(want) || target == want,
        Mount::Bind { target, .. } => target == want,
        Mount::Tmpfs { .. } => false,
    })
}

/// Whether it is on the network `want` names, by name or by the start of its id: the ones it was made on or has
/// been connected to, running or not.
fn on_network<F: Fs>(engine: &Engine<F>, c: &ContainerRecord, want: &str) -> bool {
    let first = match &c.request.network_mode {
        NetworkMode::Bridge => Some("bridge"),
        NetworkMode::Host => Some("host"),
        NetworkMode::None => Some("none"),
        NetworkMode::Named(name) => Some(name.as_str()),
        NetworkMode::Container(_) => None,
    };
    let all = engine.network_list();
    first
        .into_iter()
        .chain(c.request.extra_networks.iter().map(String::as_str))
        .any(|name| {
            name == want
                || all
                    .iter()
                    .any(|(n, ..)| n.name == name && want.len() >= 2 && n.id.starts_with(want))
        })
}

/// Docker's `name` filter: a pattern found anywhere in the name (with its slash), `^` and `$` holding it to an end.
fn named(patterns: &[String], name: &str) -> bool {
    let full = format!("/{name}");
    patterns.is_empty()
        || patterns.iter().any(|pattern| {
            let (at_start, rest) = pattern
                .strip_prefix('^')
                .map_or((false, pattern.as_str()), |r| (true, r));
            let (at_end, rest) = rest.strip_suffix('$').map_or((false, rest), |r| (true, r));
            let fits = |hay: &str| match (at_start, at_end) {
                (true, true) => hay == rest,
                (true, false) => hay.starts_with(rest),
                (false, true) => hay.ends_with(rest),
                (false, false) => hay.contains(rest),
            };
            fits(&full) || fits(name)
        })
}
