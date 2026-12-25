//! The events stream: what `docker events`, Compose's `up --wait` and Testcontainers' waiters read.
//!
//! `GET /events` answers with one JSON object per line for as long as the client stays. [`EventMessage`] is that
//! object and [`EventFilter`] is the rule for who sees it.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::error::ApiError;
use crate::filters::Filters;
use crate::parse::Timestamp;

/// The `Type` of an event about a container.
pub const TYPE_CONTAINER: &str = "container";
/// The `Type` of an event about an image.
pub const TYPE_IMAGE: &str = "image";
/// The `Type` of an event about a volume.
pub const TYPE_VOLUME: &str = "volume";
/// The `Type` of an event about a network.
pub const TYPE_NETWORK: &str = "network";
/// The `Type` of an event about the engine.
pub const TYPE_DAEMON: &str = "daemon";

/// The filter keys `GET /events` accepts.
pub const FILTER_KEYS: &[&str] = &[
    "config",
    "container",
    "daemon",
    "event",
    "image",
    "label",
    "network",
    "node",
    "plugin",
    "scope",
    "secret",
    "service",
    "type",
    "volume",
];

/// What an event is about.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct EventActor {
    /// The id of the container, image, network; the name of a volume.
    #[serde(rename = "ID")]
    pub id: String,
    /// More about it. A container event carries `image`, `name` and every label; `die` adds `exitCode`;
    /// `exec_die` adds `execID` and `exitCode`; a network `connect` carries `container`.
    #[serde(rename = "Attributes")]
    pub attributes: BTreeMap<String, String>,
}

/// One line of the events stream.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct EventMessage {
    /// `container`, `image`, `volume`, `network`, `daemon`, ...
    #[serde(rename = "Type")]
    pub kind: String,
    /// What happened: `create`, `start`, `die`, `destroy`, `health_status: healthy`, `exec_create: ls -l`, ...
    #[serde(rename = "Action")]
    pub action: String,
    /// What it happened to.
    #[serde(rename = "Actor")]
    pub actor: EventActor,
    /// `local`.
    pub scope: String,
    /// When, unix seconds.
    pub time: i64,
    /// When, unix nanoseconds.
    #[serde(rename = "timeNano")]
    pub time_nano: i64,
}

/// The health a `health_status` event reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HealthStatus {
    /// The first passing check, or the first after failures.
    Healthy,
    /// `Retries` failures in a row.
    Unhealthy,
}

/// The action of a health change: `health_status: healthy`, with the colon and the space, as clients match it.
#[must_use]
pub fn health_status_action(status: HealthStatus) -> &'static str {
    match status {
        HealthStatus::Healthy => "health_status: healthy",
        HealthStatus::Unhealthy => "health_status: unhealthy",
    }
}

/// The action of an exec being created: `exec_create: ` and the command line.
#[must_use]
pub fn exec_create_action(command: &str) -> String {
    format!("exec_create: {command}")
}

/// The action of an exec starting: `exec_start: ` and the command line.
#[must_use]
pub fn exec_start_action(command: &str) -> String {
    format!("exec_start: {command}")
}

/// The action of an exec ending. Its exit code is in the attributes, as `exitCode`, beside `execID`.
pub const EXEC_DIE_ACTION: &str = "exec_die";

impl EventMessage {
    /// An event at `at`, in the `local` scope.
    #[must_use]
    pub fn new(kind: &str, action: &str, actor_id: &str, at: Timestamp) -> Self {
        Self {
            kind: kind.to_owned(),
            action: action.to_owned(),
            actor: EventActor {
                id: actor_id.to_owned(),
                attributes: BTreeMap::new(),
            },
            scope: "local".to_owned(),
            time: at.secs,
            time_nano: at.as_nanos(),
        }
    }

    /// Adds an attribute.
    #[must_use]
    pub fn with(mut self, name: &str, value: &str) -> Self {
        self.actor
            .attributes
            .insert(name.to_owned(), value.to_owned());
        self
    }

    /// When it happened.
    #[must_use]
    pub fn at(&self) -> Timestamp {
        if self.time_nano != 0 {
            Timestamp::from_nanos(self.time_nano)
        } else {
            Timestamp::from_secs(self.time)
        }
    }

    /// The line on the wire: one JSON object and a line feed.
    #[must_use]
    pub fn to_line(&self) -> Vec<u8> {
        // Strings and numbers always serialise; the fallback keeps this free of panics.
        let mut line = serde_json::to_vec(self).unwrap_or_else(|_| b"{}".to_vec());
        line.push(b'\n');
        line
    }
}

/// `repo:tag` without the tag; a digest or a bare name is left alone.
fn strip_tag(image: &str) -> &str {
    if image.contains('@') {
        return image;
    }
    match image.rsplit_once(':') {
        Some((name, tag)) if !tag.contains('/') && !name.is_empty() => name,
        _ => image,
    }
}

/// Who sees an event: the `filters`, `since` and `until` of one `GET /events`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EventFilter {
    filters: Filters,
    since: Option<Timestamp>,
    until: Option<Timestamp>,
}

impl EventFilter {
    /// A filter from a request's parameters.
    ///
    /// # Errors
    /// A 400 for a filter key the events endpoint does not have.
    pub fn new(
        filters: Filters,
        since: Option<Timestamp>,
        until: Option<Timestamp>,
    ) -> Result<Self, ApiError> {
        filters.validate(FILTER_KEYS)?;
        Ok(Self {
            filters,
            since,
            until,
        })
    }

    /// Whether the stream is over at `now`: `until` has passed.
    #[must_use]
    pub fn ended(&self, now: Timestamp) -> bool {
        self.until.is_some_and(|until| now > until)
    }

    /// How long from `now` until the stream is over, for a stream with an `until`: what its reader may sleep.
    #[must_use]
    pub fn ends_in(&self, now: Timestamp) -> Option<std::time::Duration> {
        let left = self.until?.as_nanos().saturating_sub(now.as_nanos());
        // One nanosecond past it: the stream is over once `until` has passed, not at it.
        Some(std::time::Duration::from_nanos(
            u64::try_from(left).unwrap_or(0).saturating_add(1),
        ))
    }

    /// Whether the event's time is inside `since` and `until`, both inclusive.
    #[must_use]
    pub fn in_window(&self, event: &EventMessage) -> bool {
        let at = event.at();
        self.since.is_none_or(|since| at >= since) && self.until.is_none_or(|until| at <= until)
    }

    /// Whether the client should see this event: inside the time window and passing every filter key.
    /// Values under one key are alternatives; keys must all hold.
    #[must_use]
    pub fn matches(&self, event: &EventMessage) -> bool {
        let f = &self.filters;
        self.in_window(event)
            && self.matches_action(&event.action)
            && f.exact_match("type", &event.kind)
            && f.exact_match("scope", &event.scope)
            && self.matches_image(event)
            && [
                TYPE_CONTAINER,
                TYPE_VOLUME,
                TYPE_NETWORK,
                TYPE_DAEMON,
                "plugin",
                "node",
                "service",
                "secret",
                "config",
            ]
            .iter()
            .all(|kind| self.matches_named(kind, event))
            && f.match_kv_list("label", &event.actor.attributes)
    }

    /// `event=health_status` sees `health_status: healthy`; so do `exec_create` and `exec_start` see theirs.
    /// With any other value the action must be equal.
    fn matches_action(&self, action: &str) -> bool {
        let wanted = self.filters.get("event");
        let loose = wanted
            .iter()
            .any(|w| matches!(w.as_str(), "health_status" | "exec_create" | "exec_start"));
        if loose {
            self.filters.fuzzy_match("event", action)
        } else {
            self.filters.exact_match("event", action)
        }
    }

    /// A filter on `container` (or `volume`, `network`, ...) passes events whose actor id or `name` attribute
    /// starts with a value. As in Docker, the event's type is not looked at: add `type=container` to be strict.
    fn matches_named(&self, kind: &str, event: &EventMessage) -> bool {
        let name = event
            .actor
            .attributes
            .get("name")
            .map_or("", String::as_str);
        self.filters.fuzzy_match(kind, &event.actor.id) || self.filters.fuzzy_match(kind, name)
    }

    /// A filter on `image` passes image events by id or name, and container events by their `image` attribute,
    /// with or without the tag.
    fn matches_image(&self, event: &EventMessage) -> bool {
        if !self.filters.contains("image") {
            return true;
        }
        let attribute = if event.kind == TYPE_IMAGE {
            "name"
        } else {
            "image"
        };
        let name = event
            .actor
            .attributes
            .get(attribute)
            .map_or("", String::as_str);
        let id = event.actor.id.as_str();
        [id, name, strip_tag(id), strip_tag(name)]
            .iter()
            .any(|candidate| self.filters.get("image").iter().any(|w| w == candidate))
    }
}

#[cfg(test)]
mod tests;
