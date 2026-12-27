//! The Docker Engine API on a Unix socket: `doze-dockerapi`'s routes mapped onto the engine.
//!
//! Everything a route needs is answered from the engine's own operations; nothing here keeps state. A route the
//! engine has nothing behind answers 501 with a sentence saying so, never a success that is not one.

mod containerfilter;
mod containers;
mod create;
mod files;
pub(crate) mod gone;
mod hostoptions;
pub mod http;
mod imagefilter;
mod images;
pub(crate) use images::line as pull_line;
pub(crate) mod inspect;
mod login;
mod networks;
mod othervolumes;
mod streams;
mod system;
mod volumes;

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::sync::Arc;

use doze_containers_proto::{ErrorCode, Fault};
use doze_dockerapi::route::route;
use doze_dockerapi::{ApiError, ApiVersion, Route, Supported};
use doze_fs::fs::Fs;
use serde::Serialize;

use self::http::{Chunked, Conn, Head};
pub(crate) use self::login::{build_logins, login, said};
use crate::engine::Engine;

/// The API versions served: what `doze-dockerapi`'s bodies were written against.
pub const VERSIONS: Supported = Supported::DEFAULT;

/// A fault of the engine as Docker's status code and message.
pub(crate) fn api_error(fault: Fault) -> ApiError {
    let hint = fault.hint.map(|h| format!(" ({h})")).unwrap_or_default();
    let message = format!("{}{hint}", fault.message);
    match fault.code {
        ErrorCode::NotFound => ApiError::NotFound(message),
        ErrorCode::Conflict | ErrorCode::InUse => ApiError::Conflict(message),
        ErrorCode::Invalid | ErrorCode::Protocol => ApiError::BadRequest(message),
        ErrorCode::Unchanged => ApiError::NotModified,
        ErrorCode::Unsupported => ApiError::NotImplemented(message),
        ErrorCode::WakeFailed => {
            ApiError::Internal(format!("Doze Containers could not start its VM: {message}"))
        }
        ErrorCode::Registry | ErrorCode::Host | ErrorCode::Cancelled | ErrorCode::Internal => {
            ApiError::Internal(message)
        }
    }
}

/// As [`api_error`], for a name that is taken: Docker's sentence says what to do itself, and programs read it, so the
/// engine's hint is left out.
pub(crate) fn dockers_words(mut fault: Fault) -> ApiError {
    if fault.code == ErrorCode::Conflict {
        fault.hint = None;
    }
    api_error(fault)
}

/// One request being answered.
pub(crate) struct Exchange<'a, F: Fs> {
    pub engine: &'a Arc<Engine<F>>,
    /// The connection; taken by a hijack.
    pub conn: Option<Conn>,
    pub head: Head,
    pub body: Vec<u8>,
    pub version: ApiVersion,
    /// An answer has begun: an error can no longer be sent as one.
    pub begun: bool,
    /// Headers to add to the next streamed answer.
    pub extra: Vec<(&'static str, String)>,
}

fn standard_headers(version: ApiVersion) -> Vec<(&'static str, String)> {
    vec![
        ("Api-Version", version.to_string()),
        ("Docker-Experimental", "false".to_owned()),
        ("Ostype", "linux".to_owned()),
        (
            "Server",
            concat!("Docker/29.0.0-doze.", env!("CARGO_PKG_VERSION"), " (linux)").to_owned(),
        ),
    ]
}

impl<F: Fs> Exchange<'_, F> {
    fn send(&mut self, status: u16, content_type: Option<&str>, body: &[u8]) {
        let mut headers = standard_headers(self.version);
        if let Some(content_type) = content_type {
            headers.push(("Content-Type", content_type.to_owned()));
        }
        let head_only = self.head.method == "HEAD";
        self.begun = true;
        let sent = self
            .conn
            .as_mut()
            .map(|c| c.send(status, &headers, body, head_only));
        if !matches!(sent, Some(Ok(()))) {
            self.conn = None;
        }
    }

    /// Answers with a JSON body.
    pub(crate) fn json<T: Serialize>(&mut self, status: u16, value: &T) -> Result<(), ApiError> {
        let body = serde_json::to_vec(value).map_err(|e| ApiError::Internal(e.to_string()))?;
        self.send(status, Some("application/json"), &body);
        Ok(())
    }

    /// Answers with no body: 204, 304 or 200.
    pub(crate) fn empty(&mut self, status: u16) {
        self.send(status, None, b"");
    }

    /// Answers with `extra` headers after the standard ones, and `body` (a ping's "OK", an archive's stat).
    pub(crate) fn headers(&mut self, status: u16, extra: Vec<(&'static str, String)>, body: &[u8]) {
        let mut headers = standard_headers(self.version);
        headers.extend(extra);
        let head_only = self.head.method == "HEAD";
        self.begun = true;
        let sent = self
            .conn
            .as_mut()
            .map(|c| c.send(status, &headers, body, head_only));
        if !matches!(sent, Some(Ok(()))) {
            self.conn = None;
        }
    }

    /// Begins a streamed answer and runs `body` with its writer. The connection is kept if the stream ended
    /// cleanly.
    pub(crate) fn stream(
        &mut self,
        content_type: &str,
        body: impl FnOnce(&mut Chunked<'_, UnixStream>, &UnixStream) -> std::io::Result<()>,
    ) {
        let mut headers = standard_headers(self.version);
        headers.push(("Content-Type", content_type.to_owned()));
        headers.append(&mut self.extra);
        self.begun = true;
        let Some(mut conn) = self.conn.take() else {
            return;
        };
        let Ok(probe) = conn.stream().try_clone() else {
            return;
        };
        let finished = conn.chunked(200, &headers).and_then(|mut chunked| {
            body(&mut chunked, &probe)?;
            chunked.finish()
        });
        if finished.is_ok() {
            self.conn = Some(conn);
        }
    }

    /// Takes the connection over as a raw stream. Returns its two directions; what the client had already sent
    /// is in front of the reading one.
    pub(crate) fn hijack(&mut self, content_type: &str) -> Option<Hijacked> {
        self.begun = true;
        let upgrade = self.head.upgrade();
        let (stream, early) = self.conn.take()?.hijack(upgrade, content_type).ok()?;
        let label = format!(
            "{} {}",
            self.head.method,
            self.head.target.split('?').next().unwrap_or_default()
        );
        split_hijacked(stream, early, label)
    }

    /// Takes the connection over after `101 Switching Protocols` to `protocol`, as BuildKit's `/grpc` and `/session`
    /// ask (`Upgrade: h2c`).
    pub(crate) fn switch(&mut self, protocol: &str) -> Option<Hijacked> {
        self.begun = true;
        let (stream, early) = self.conn.take()?.switch(protocol).ok()?;
        let label = format!("{} {}", self.head.method, self.head.target);
        split_hijacked(stream, early, label)
    }

    /// The request's body as JSON of a type; an empty body is the type's default.
    pub(crate) fn parse<T: serde::de::DeserializeOwned + Default>(&self) -> Result<T, ApiError> {
        doze_dockerapi::body::parse_body_or_default(&self.body)
    }
}

/// A connection taken over: the way to the client, the way from it, and what closes it.
pub(crate) type Hijacked = (
    Box<dyn Write + Send>,
    Box<dyn Read + Send>,
    crate::streams::Closer,
);

/// A taken-over connection as its three parts: the way to the client, the way from it, and what closes it.
///
/// macOS does not send the end to a client that has already half-closed its side when the connection is shut down
/// while another descriptor of it is open (`shutdown` fails with ENOTCONN and the peer reads nothing). So no read
/// of the client blocks without a bound, and once the connection is closed (`done`) the reader gives the end, its
/// thread lets its descriptor go, and the last descriptor closing ends the connection for the client. (2,000 execs
/// 8 at a time without the bound: 6 hung until their CLI was killed.)
///
/// Nor does macOS always wake a `read` blocked on a Unix socket when the client half-closes its side
/// ([`crate::readable`] says what is lost and how often; traced here: a `docker exec -i` whose input was closed at
/// once read its end only when its 1 s bound expired, 1 in about 500 of the `-i` kinds 8 at a time). So a read of
/// the client first waits there for it to be readable, then reads what is there. [`SAFETY_BOUND`] bounds both, only
/// so that a connection closed by the server (`done`) is seen even if no event comes.
pub(crate) fn split_hijacked(
    stream: UnixStream,
    early: Vec<u8>,
    label: String,
) -> Option<Hijacked> {
    crate::streams::trace(&label, "hijacked");
    // (`DOZE_CONTAINERS_UNBOUNDED_READS` takes the wait and the bound away: only to reproduce the hang they prevent.)
    let bound = (!crate::readable::unguarded()).then_some(SAFETY_BOUND);
    if bound.is_some() {
        let _ = stream.set_read_timeout(bound);
    }
    let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let reader = std::io::Cursor::new(early).chain(Bounded {
        inner: stream.try_clone().ok()?,
        done: Arc::clone(&done),
        bound,
        label: label.clone(),
    });
    let closing = stream.try_clone().ok()?;
    let close: crate::streams::Closer = Box::new(move || {
        done.store(true, std::sync::atomic::Ordering::Relaxed);
        crate::streams::trace(&label, "closed both ways");
        drop(closing.shutdown(std::net::Shutdown::Both));
    });
    Some((Box::new(Closing(stream)), Box::new(reader), close))
}

/// The longest a read of a taken-over connection waits without an event before it looks whether the connection
/// was closed by the server. Not what ends a wait for the client: `poll` does.
const SAFETY_BOUND: std::time::Duration = std::time::Duration::from_secs(1);

/// A hijacked connection's reading side: waits in `poll` for the client, then reads; a wait that reaches the safety
/// bound is tried again until the connection is closed, then it is the end.
struct Bounded {
    inner: UnixStream,
    done: Arc<std::sync::atomic::AtomicBool>,
    /// `None` when reads are unbounded (no wait in `poll` either).
    bound: Option<std::time::Duration>,
    label: String,
}

impl Read for Bounded {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        loop {
            if self.done.load(std::sync::atomic::Ordering::Relaxed) {
                return Ok(0);
            }
            if let Some(bound) = self.bound {
                // Nothing within the safety bound: look at `done` again.
                if !crate::readable::wait(&self.inner, Some(bound))? {
                    continue;
                }
            }
            match self.inner.read(buf) {
                Err(e)
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::WouldBlock
                            | std::io::ErrorKind::TimedOut
                            | std::io::ErrorKind::Interrupted
                    ) =>
                {
                    crate::streams::trace(&self.label, "readable, then a read that found nothing");
                }
                other => return other,
            }
        }
    }
}

/// A hijacked connection's writing side: when the handler lets go of it, the client sees the end of the stream.
struct Closing(UnixStream);

impl Write for Closing {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        self.0.write(data)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.0.flush()
    }
}

impl Drop for Closing {
    fn drop(&mut self) {
        let _ = self.0.shutdown(std::net::Shutdown::Both);
    }
}

/// Serves one connection until the client closes it or a stream takes it over. `first` is what was already read
/// from it.
pub fn serve<F: Fs>(engine: &Arc<Engine<F>>, stream: UnixStream, first: Vec<u8>) {
    let mut conn = Some(Conn::new(stream, first));
    while let Some(mut current) = conn.take() {
        // The head first: a body that is an archive (`docker cp` into a container) is read by its handler as it
        // comes; every other body is JSON and is read whole here, within its bound.
        let request = match current.head().and_then(|head| match head {
            Some(head) if streams_body(&head) => Ok(Some(http::Request {
                head,
                body: Vec::new(),
            })),
            Some(head) => current
                .read_body(&head)
                .map(|body| Some(http::Request { head, body })),
            None => Ok(None),
        }) {
            Ok(Some(request)) => request,
            Ok(None) => return,
            Err(e) => {
                let body = format!("{{\"message\":\"{e}\"}}");
                let _ = current.send(
                    400,
                    &[("Content-Type", "application/json".to_owned())],
                    body.as_bytes(),
                    false,
                );
                return;
            }
        };
        engine.busy();
        let closes = request
            .head
            .header("connection")
            .is_some_and(|c| c.eq_ignore_ascii_case("close"));
        let mut exchange = Exchange {
            engine,
            conn: Some(current),
            head: request.head,
            body: request.body,
            version: VERSIONS.max,
            begun: false,
            extra: Vec::new(),
        };
        let began = std::time::Instant::now();
        let outcome = answer(&mut exchange);
        if crate::util::tracing() {
            crate::util::trace(
                format_args!("http {} {}", exchange.head.method, exchange.head.target),
                began,
            );
        }
        if let Err(error) = outcome {
            if !exchange.begun {
                match error.body() {
                    Some(body) => exchange.send(error.status(), Some("application/json"), &body),
                    None => exchange.empty(error.status()),
                }
            } else {
                exchange.conn = None;
            }
        }
        engine.idle();
        // A client that said `Connection: close` reads until the connection ends.
        conn = exchange.conn.take().filter(|_| !closes);
    }
}

/// Tells the engine why it is busy, and starts the boot early for a create.
fn told<F: Fs>(x: &Exchange<'_, F>, route: &Route) {
    let path = x.head.target.split('?').next().unwrap_or_default();
    x.engine.because(format!(
        "docker: {} {}",
        x.head.method,
        path.trim_start_matches("/v1.")
            .trim_start_matches(|c: char| c.is_ascii_digit())
    ));
    if matches!(route, Route::ContainerCreate(_)) {
        // A create is followed by a start in every `docker run` and every Compose `up`: the boot begins now.
        x.engine.wake_early("docker: POST /containers/create");
    }
}

fn answer<F: Fs>(x: &mut Exchange<'_, F>) -> Result<(), ApiError> {
    let routed = route(&x.head.method, &x.head.target).map_err(ApiError::from)?;
    x.version = VERSIONS.negotiate(routed.version)?;
    told(x, &routed.route);
    match routed.route {
        Route::Ping { .. }
        | Route::Version
        | Route::Info
        | Route::SystemDf(_)
        | Route::Events(_)
        | Route::Auth
        | Route::PluginList(_)
        | Route::BuildCancel { .. } => system::answer(x, routed.route),
        // Docker's 503 outside a swarm, or a refusal by name: the router's answer, sent as it is
        Route::Unserved(error) => Err(error),
        Route::ImageCreate(_)
        | Route::ImageList(_)
        | Route::ImageInspect { .. }
        | Route::ImageHistory { .. }
        | Route::ImageTag { .. }
        | Route::ImageRemove { .. }
        | Route::ImagePrune(_)
        | Route::BuildPrune(_)
        | Route::ImagePush { .. }
        | Route::ImageGet(_)
        | Route::ImageLoad(_)
        | Route::DistributionInspect { .. } => images::answer(x, routed.route),
        Route::ContainerArchiveHead { .. }
        | Route::ContainerArchiveGet { .. }
        | Route::ContainerArchivePut { .. }
        | Route::ContainerExport { .. }
        | Route::ContainerChanges { .. } => files::answer(x, routed.route),
        Route::ContainerTop { ref ps_args, .. }
            if ps_args
                .as_deref()
                .is_none_or(|a| a.is_empty() || a == "-ef") =>
        {
            files::answer(x, routed.route)
        }
        Route::ContainerLogs { .. }
        | Route::ContainerAttach { .. }
        | Route::ContainerWait { .. }
        | Route::ExecCreate { .. }
        | Route::ExecStart { .. }
        | Route::ExecInspect { .. }
        | Route::ExecResize { .. }
        | Route::ContainerResize { .. }
        | Route::ContainerStats { .. }
        | Route::ContainerTop { .. } => streams::answer(x, routed.route),
        Route::VolumeList(_)
        | Route::VolumeCreate
        | Route::VolumePrune(_)
        | Route::VolumeRemove { .. }
        | Route::VolumeInspect { .. } => volumes::answer(x, routed.route),
        Route::NetworkList(_)
        | Route::NetworkInspect { .. }
        | Route::NetworkCreate
        | Route::NetworkPrune(_)
        | Route::NetworkRemove { .. }
        | Route::NetworkConnect { .. }
        | Route::NetworkDisconnect { .. } => networks::answer(x, routed.route),
        Route::Build(params) => crate::build::classic::answer(x, params),
        Route::Grpc | Route::Session => crate::build::kit::answer(x, &routed.route),
        other => containers::answer(x, other),
    }
}

/// Docker's word for a container's state, for the tests of "a sleeping container is `running` to Docker's clients".
#[cfg(test)]
pub(crate) fn state_word_for_tests(record: &crate::state::ContainerRecord) -> &'static str {
    inspect::state_word(record)
}

/// One removal of a prune. A prune lists and then removes, one thing at a time, and what it listed may have
/// gone by itself (a `--rm` container that exited) or come into use since: that one is passed over (`None`) and
/// the prune goes on. It used to answer the whole prune with that refusal, after deleting part of the list and
/// with no word of what went. Any other failure is still the prune's.
pub(crate) fn pruned<T>(removed: Result<T, Fault>) -> Result<Option<T>, ApiError> {
    match removed {
        Ok(done) => Ok(Some(done)),
        Err(f) if matches!(f.code, ErrorCode::NotFound | ErrorCode::Conflict) => Ok(None),
        Err(f) => Err(api_error(f)),
    }
}

/// What `GET /containers/<id>/json` answers for a record, for tests of what an inspect shows.
#[cfg(test)]
pub(crate) fn inspect_for_tests<F: Fs>(
    engine: &Engine<F>,
    record: &crate::state::ContainerRecord,
) -> serde_json::Value {
    inspect::container(engine, record)
}

/// Whether a request's body is read by its handler as a stream: an archive put into a container, an image archive,
/// a build context.
fn streams_body(head: &Head) -> bool {
    let path = head.target.split('?').next().unwrap_or_default();
    (head.method == "PUT" && path.ends_with("/archive"))
        || (head.method == "POST" && (path.ends_with("/images/load") || path.ends_with("/build")))
}

/// The 501 for a call Docker has and this engine does not, saying what it waits for.
pub(crate) fn not_yet(what: &str, waits_for: &str) -> ApiError {
    ApiError::NotImplemented(format!(
        "Doze Containers does not do {what} yet: {waits_for}"
    ))
}
