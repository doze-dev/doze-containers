//! Query parameters of the container, exec, network, volume and system routes.

use crate::error::ApiError;
use crate::filters::Filters;
use crate::query::Query;

fn required(q: &Query, name: &str) -> Result<String, ApiError> {
    q.opt(name)
        .ok_or_else(|| ApiError::bad_request(format!("missing parameter {name}")))
}

/// `POST /containers/create`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CreateParams {
    /// `name`: the name to give the container; the engine invents one when absent.
    pub name: Option<String>,
    /// `platform`: `os/arch[/variant]` of the image to use.
    pub platform: Option<String>,
}

impl CreateParams {
    pub(crate) fn parse(q: &Query) -> Self {
        Self {
            name: q.opt("name"),
            platform: q.opt("platform"),
        }
    }
}

/// `GET /containers/json`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ListParams {
    /// `all`: include containers that are not running.
    pub all: bool,
    /// `limit`: at most this many, newest first.
    pub limit: Option<i64>,
    /// `size`: compute `SizeRw` and `SizeRootFs`.
    pub size: bool,
    /// `filters`.
    pub filters: Filters,
}

impl ListParams {
    pub(crate) fn parse(q: &Query) -> Result<Self, ApiError> {
        Ok(Self {
            all: q.flag("all"),
            limit: q.int("limit")?,
            size: q.flag("size"),
            filters: q.filters()?,
        })
    }
}

/// `DELETE /containers/{id}`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RemoveParams {
    /// `force`: kill it first if it runs.
    pub force: bool,
    /// `v`: remove its anonymous volumes too.
    pub volumes: bool,
    /// `link`: remove the legacy link of this name, not the container.
    pub link: bool,
}

impl RemoveParams {
    pub(crate) fn parse(q: &Query) -> Self {
        Self {
            force: q.flag("force"),
            volumes: q.flag("v"),
            link: q.flag("link"),
        }
    }
}

/// `GET`, `HEAD` and `PUT /containers/{id}/archive`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ArchiveParams {
    /// `path`: the file or directory inside the container.
    pub path: String,
    /// `noOverwriteDirNonDir` (PUT): refuse to replace a directory with a file or a file with a directory.
    pub no_overwrite_dir_non_dir: bool,
    /// `copyUIDGID` (PUT): keep the owner ids of the archive.
    pub copy_uid_gid: bool,
}

impl ArchiveParams {
    pub(crate) fn parse(q: &Query) -> Result<Self, ApiError> {
        Ok(Self {
            path: required(q, "path")?,
            no_overwrite_dir_non_dir: q.flag("noOverwriteDirNonDir"),
            copy_uid_gid: q.flag("copyUIDGID"),
        })
    }
}

/// `POST /containers/{id}/attach`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AttachParams {
    /// `detachKeys`: the key sequence that detaches, such as `ctrl-p,ctrl-q`.
    pub detach_keys: Option<String>,
    /// `logs`: replay what was already written.
    pub logs: bool,
    /// `stream`: stay attached to what is written from now on.
    pub stream: bool,
    /// `stdin`: carry the client's bytes to the container's stdin.
    pub stdin: bool,
    /// `stdout`.
    pub stdout: bool,
    /// `stderr`.
    pub stderr: bool,
}

impl AttachParams {
    pub(crate) fn parse(q: &Query) -> Self {
        Self {
            detach_keys: q.opt("detachKeys"),
            logs: q.flag("logs"),
            stream: q.flag("stream"),
            stdin: q.flag("stdin"),
            stdout: q.flag("stdout"),
            stderr: q.flag("stderr"),
        }
    }
}

/// `GET /containers/{id}/logs`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LogsParams {
    /// `follow`: keep the stream open.
    pub follow: bool,
    /// `stdout`.
    pub stdout: bool,
    /// `stderr`.
    pub stderr: bool,
    /// `since`: a timestamp, see [`crate::parse::parse_timestamp`].
    pub since: Option<String>,
    /// `until`: a timestamp.
    pub until: Option<String>,
    /// `timestamps`: put an RFC 3339 time in front of each line.
    pub timestamps: bool,
    /// `tail`: `all` or a number of lines from the end.
    pub tail: Option<String>,
    /// `details`: include the log driver's extra attributes.
    pub details: bool,
}

impl LogsParams {
    pub(crate) fn parse(q: &Query) -> Self {
        Self {
            follow: q.flag("follow"),
            stdout: q.flag("stdout"),
            stderr: q.flag("stderr"),
            since: q.opt("since"),
            until: q.opt("until"),
            timestamps: q.flag("timestamps"),
            tail: q.opt("tail"),
            details: q.flag("details"),
        }
    }

    /// How many lines from the end, `None` for all of them (`tail` absent, `all`, or not a number, as Docker treats it).
    #[must_use]
    pub fn tail_lines(&self) -> Option<u64> {
        self.tail.as_deref().and_then(|t| t.parse().ok())
    }
}

/// `POST /containers/{id}/stop` and `/restart`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StopParams {
    /// `signal`: what to send first, in place of the container's stop signal.
    pub signal: Option<String>,
    /// `t`: seconds to wait before killing; `-1` waits for ever.
    pub timeout: Option<i64>,
}

impl StopParams {
    pub(crate) fn parse(q: &Query) -> Result<Self, ApiError> {
        Ok(Self {
            signal: q.opt("signal"),
            timeout: q.int("t")?,
        })
    }
}

/// `GET /containers/{id}/stats`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StatsParams {
    /// `stream`: keep sending samples. True when not sent.
    pub stream: bool,
    /// `one-shot`: with `stream=false`, answer with the first sample without waiting for a second.
    pub one_shot: bool,
}

impl StatsParams {
    pub(crate) fn parse(q: &Query) -> Self {
        Self {
            stream: q.flag_or("stream", true),
            one_shot: q.flag("one-shot"),
        }
    }
}

/// When `POST /containers/{id}/wait` answers.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum WaitCondition {
    /// As soon as the container is not running (at once if it already is not).
    #[default]
    NotRunning,
    /// At its next exit, even if it is stopped now.
    NextExit,
    /// When it is removed.
    Removed,
}

impl WaitCondition {
    /// Reads the `condition` parameter.
    ///
    /// # Errors
    /// A 400 for a word Docker does not know.
    pub fn parse(s: &str) -> Result<Self, ApiError> {
        match s {
            "" | "not-running" => Ok(Self::NotRunning),
            "next-exit" => Ok(Self::NextExit),
            "removed" => Ok(Self::Removed),
            other => Err(ApiError::bad_request(format!(
                "invalid condition: {:?}",
                other.chars().take(40).collect::<String>()
            ))),
        }
    }

    /// The word on the wire.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NotRunning => "not-running",
            Self::NextExit => "next-exit",
            Self::Removed => "removed",
        }
    }
}

/// `POST /containers/{id}/resize` and `/exec/{id}/resize`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ResizeParams {
    /// `h`: rows.
    pub height: u32,
    /// `w`: columns.
    pub width: u32,
}

impl ResizeParams {
    pub(crate) fn parse(q: &Query) -> Result<Self, ApiError> {
        let side = |name: &str| -> Result<u32, ApiError> {
            let n = q.int(name)?.unwrap_or(0);
            u32::try_from(n)
                .map_err(|_| ApiError::bad_request(format!("invalid value for {name}: {n}")))
        };
        Ok(Self {
            height: side("h")?,
            width: side("w")?,
        })
    }
}

/// `GET /events`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EventsParams {
    /// `since`: replay stored events from this time on.
    pub since: Option<String>,
    /// `until`: close the stream at this time.
    pub until: Option<String>,
    /// `filters`, see [`crate::events::EventFilter`].
    pub filters: Filters,
}

impl EventsParams {
    pub(crate) fn parse(q: &Query) -> Result<Self, ApiError> {
        Ok(Self {
            since: q.opt("since"),
            until: q.opt("until"),
            filters: q.filters()?,
        })
    }
}

/// `GET /networks/{id}`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NetworkInspectParams {
    /// `verbose`: include swarm service details.
    pub verbose: bool,
    /// `scope`: `local`, `swarm` or `global`.
    pub scope: Option<String>,
}

impl NetworkInspectParams {
    pub(crate) fn parse(q: &Query) -> Self {
        Self {
            verbose: q.flag("verbose"),
            scope: q.opt("scope"),
        }
    }
}

/// `GET /system/df`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DfParams {
    /// `type`, repeated: `container`, `image`, `volume`, `build-cache`. Empty means all.
    pub types: Vec<String>,
}

impl DfParams {
    pub(crate) fn parse(q: &Query) -> Self {
        Self {
            types: q.all("type"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn q(s: &str) -> Query {
        Query::parse(s).unwrap()
    }

    #[test]
    fn defaults_and_values() {
        assert!(StatsParams::parse(&q("")).stream);
        assert!(!StatsParams::parse(&q("stream=false")).stream);
        assert!(StatsParams::parse(&q("stream=0&one-shot=1")).one_shot);
        let stop = StopParams::parse(&q("t=-1&signal=SIGINT")).unwrap();
        assert_eq!(
            (stop.timeout, stop.signal.as_deref()),
            (Some(-1), Some("SIGINT"))
        );
        assert!(StopParams::parse(&q("t=soon")).is_err());
        let rm = RemoveParams::parse(&q("force=1&v=true"));
        assert!(rm.force && rm.volumes && !rm.link);
        assert_eq!(
            ResizeParams::parse(&q("h=40&w=120")).unwrap(),
            ResizeParams {
                height: 40,
                width: 120
            }
        );
        assert!(ResizeParams::parse(&q("h=-1")).is_err());
        assert!(ArchiveParams::parse(&q("")).is_err());
        assert_eq!(
            DfParams::parse(&q("type=image&type=volume")).types,
            ["image", "volume"]
        );
    }

    #[test]
    fn tail_and_wait() {
        assert_eq!(LogsParams::parse(&q("tail=10")).tail_lines(), Some(10));
        assert_eq!(LogsParams::parse(&q("tail=all")).tail_lines(), None);
        assert_eq!(LogsParams::parse(&q("")).tail_lines(), None);
        for c in [
            WaitCondition::NotRunning,
            WaitCondition::NextExit,
            WaitCondition::Removed,
        ] {
            assert_eq!(WaitCondition::parse(c.as_str()).unwrap(), c);
        }
        assert_eq!(WaitCondition::parse("").unwrap(), WaitCondition::NotRunning);
        assert_eq!(WaitCondition::parse("gone").unwrap_err().status(), 400);
    }
}
