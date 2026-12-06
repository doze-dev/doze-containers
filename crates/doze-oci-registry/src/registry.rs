//! The registry: its limits, its clock, and the one entry point every request goes through.

use std::fmt;
use std::io::Read;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use doze_fs::fs::Fs;
use doze_oci::BlobStore;

use crate::error::{ApiError, Error, ErrorCode};
use crate::gc::{self, GcReport};
use crate::http::{Body, Headers, Method, Request, Response};
use crate::layout::Repos;
use crate::route::{Query, Route, percent_decode, route};
use crate::session::Sessions;

/// Where the registry reads the time, so that a test can move it.
pub trait Clock: Send + Sync {
    /// Now, in milliseconds since the Unix epoch.
    fn now_ms(&self) -> i64;
}

/// The system's clock.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now_ms(&self) -> i64 {
        let since = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        i64::try_from(since.as_millis()).unwrap_or(i64::MAX)
    }
}

impl<C: Clock + ?Sized> Clock for Arc<C> {
    fn now_ms(&self) -> i64 {
        (**self).now_ms()
    }
}

/// The registry's limits and choices.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    /// The largest blob an upload may grow to.
    pub max_upload_bytes: u64,
    /// How many upload sessions may be open at once.
    pub max_sessions: usize,
    /// How long an upload session may go untouched before it is removed.
    pub session_max_age_ms: i64,
    /// How long a request waits for another request on the same upload session to finish before it is refused
    /// with 409. A client that abandons a chunk and resends it at once arrives while the first is still held.
    pub session_wait_ms: u64,
    /// How long garbage collection leaves alone a manifest nothing points at and a blob nothing refers to, counted
    /// from when it was last pushed, mounted or asked after.
    pub gc_grace_ms: i64,
    /// The longest path, and the longest query, of a request.
    pub max_target_bytes: usize,
    /// The most bytes all header names and values of a request may come to.
    pub max_header_bytes: usize,
    /// Whether a push to a repository that does not exist makes it (as registries do) or is refused (as ECR does).
    pub create_on_push: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            max_upload_bytes: 16 * 1024 * 1024 * 1024,
            max_sessions: 64,
            session_max_age_ms: 24 * 60 * 60 * 1000,
            session_wait_ms: 10_000,
            gc_grace_ms: 24 * 60 * 60 * 1000,
            max_target_bytes: 1024,
            max_header_bytes: 16 * 1024,
            create_on_push: true,
        }
    }
}

/// What a handler is given of a request beside its route.
pub(crate) struct Ctx<'a> {
    pub(crate) method: Method,
    pub(crate) query: Query,
    pub(crate) headers: &'a Headers,
    pub(crate) body: &'a mut dyn Read,
}

impl Ctx<'_> {
    /// The request's `Content-Length`, if it says one.
    pub(crate) fn content_length(&self) -> Option<u64> {
        self.headers
            .get("Content-Length")
            .and_then(|v| v.trim().parse().ok())
    }
}

/// What a handler answers.
pub(crate) type Reply<F> = Result<Response<<F as Fs>::File>, ApiError>;

/// An OCI registry over one directory. See the crate's note for what it serves and `layout` for what it keeps.
///
/// One registry owns its directory: two processes, or two of these in one process, on the same directory are not
/// safe against each other. Within one, requests may be handled from many threads at once.
pub struct Registry<F: Fs> {
    pub(crate) fs: F,
    pub(crate) blobs: BlobStore<F>,
    pub(crate) repos: Repos<F>,
    pub(crate) sessions: Sessions<F>,
    pub(crate) config: Config,
    clock: Box<dyn Clock>,
    /// Held for every change to links, tags and the number of sessions, and for all of a garbage collection.
    meta: Mutex<()>,
}

impl<F: Fs> fmt::Debug for Registry<F> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Registry")
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

impl<F: Fs> Registry<F> {
    /// Opens the registry at `root`, making it if need be, and puts right what a crash left: half-written blobs are
    /// removed, upload sessions are cut back to what they acknowledged, uploads caught in the middle of being finished
    /// are finished or made resumable again, and stale sessions are removed.
    ///
    /// # Errors
    /// The disk refuses.
    pub fn open(
        fs: F,
        root: &Path,
        config: Config,
        clock: impl Clock + 'static,
    ) -> Result<Self, Error> {
        let blobs = BlobStore::open(fs.clone(), root)?;
        let repos = Repos::open(fs.clone(), &root.join("repos"))?;
        let sessions = Sessions::open(fs.clone(), &root.join("uploads"))?;
        let registry = Self {
            fs,
            blobs,
            repos,
            sessions,
            config,
            clock: Box::new(clock),
            meta: Mutex::new(()),
        };
        registry.settle_finishing()?;
        let now = registry.now();
        registry
            .sessions
            .purge(now, registry.config.session_max_age_ms)?;
        Ok(registry)
    }

    /// The store every repository's blobs and manifests are in, for an engine that runs images straight from it.
    #[must_use]
    pub fn blobs(&self) -> &BlobStore<F> {
        &self.blobs
    }

    /// Makes a repository, as a push does when `create_on_push` is set. One that is there already is left as it is.
    ///
    /// # Errors
    /// A name outside the distribution grammar, or the disk refusing.
    pub fn create_repository(&self, name: &str) -> Result<(), Error> {
        if !doze_oci::Reference::is_valid_repository(name) {
            return Err(Error::BadName(name.chars().take(100).collect()));
        }
        let _meta = self.lock();
        Ok(self.repos.create(name)?)
    }

    /// Removes what nothing refers to any more and says what it freed. The rule is in the `gc` module's note.
    ///
    /// # Errors
    /// The disk refuses. Nothing is removed unless everything could be read first.
    pub fn collect_garbage(&self) -> Result<GcReport, Error> {
        let _meta = self.lock();
        let now = self.now();
        let finishing = self.sessions.all()?.into_iter().filter_map(|s| s.finishing);
        let stores = (&self.repos, &self.blobs);
        let mut report = gc::collect(stores, finishing.collect(), now, self.config.gc_grace_ms)?;
        report.sessions = self.sessions.purge(now, self.config.session_max_age_ms)?;
        Ok(report)
    }

    pub(crate) fn now(&self) -> i64 {
        self.clock.now_ms()
    }

    pub(crate) fn lock(&self) -> MutexGuard<'_, ()> {
        self.meta.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Makes the repository a push names, or refuses if pushes may not make one.
    pub(crate) fn ensure_repo(&self, name: &str) -> Result<(), ApiError> {
        if self.repos.exists(name)? {
            return Ok(());
        }
        if !self.config.create_on_push {
            return Err(ApiError::name_unknown(name));
        }
        let _meta = self.lock();
        Ok(self.repos.create(name)?)
    }

    /// Answers one request. Every input gets a response: nothing a client sends makes this panic, and a blob is never
    /// read into memory.
    pub fn handle<B: Read>(&self, request: Request<B>) -> Response<F::File> {
        let Request {
            method,
            path,
            query,
            headers,
            mut body,
        } = request;
        let answered = self.check_limits(&path, &query, &headers).and_then(|()| {
            let path = percent_decode(&path).ok_or_else(ApiError::not_found)?;
            let mut ctx = Ctx {
                method,
                query: Query::parse(&query),
                headers: &headers,
                body: &mut body,
            };
            self.dispatch(route(&path)?, &mut ctx)
        });
        let mut response = answered.unwrap_or_else(ApiError::into_response);
        if response.header("Content-Length").is_none() {
            response
                .headers
                .push("Content-Length", response.body.len().to_string());
        }
        response
            .headers
            .push("Docker-Distribution-API-Version", "registry/2.0");
        if method == Method::Head {
            response.body = Body::Empty;
        }
        response
    }

    fn check_limits(&self, path: &str, query: &str, headers: &Headers) -> Result<(), ApiError> {
        let max = self.config.max_target_bytes;
        if path.len() > max || query.len() > max {
            let why = format!("the request's path or query is longer than {max} bytes");
            return Err(ApiError::new(414, ErrorCode::Unsupported, why));
        }
        let max = self.config.max_header_bytes;
        if headers.total_bytes() > max {
            let why = format!("the request's headers are longer than {max} bytes");
            return Err(ApiError::new(431, ErrorCode::Unsupported, why));
        }
        Ok(())
    }

    fn dispatch(&self, route: Route, ctx: &mut Ctx<'_>) -> Reply<F> {
        use Method::{Delete, Get, Head, Patch, Post, Put};
        match (route, ctx.method) {
            (Route::Base, Get | Head) => Ok(Response::json(200, &serde_json::json!({}))),
            (Route::Catalog, Get) => self.catalog(ctx),
            (Route::Blob { name, digest }, Get | Head) => self.blob_get(&name, &digest, ctx),
            (Route::Blob { name, digest }, Delete) => self.blob_delete(&name, &digest),
            (Route::UploadStart { name }, Post) => self.upload_start(&name, ctx),
            (Route::Upload { name, id }, Patch) => self.upload_chunk(&name, &id, ctx),
            (Route::Upload { name, id }, Put) => self.upload_finish(&name, &id, ctx),
            (Route::Upload { name, id }, Get) => self.upload_status(&name, &id),
            (Route::Upload { name, id }, Delete) => self.upload_cancel(&name, &id),
            (Route::Manifest { name, reference }, Get | Head) => {
                self.manifest_get(&name, &reference, ctx)
            }
            (Route::Manifest { name, reference }, Put) => self.manifest_put(&name, &reference, ctx),
            (Route::Manifest { name, reference }, Delete) => {
                self.manifest_delete(&name, &reference)
            }
            (Route::Tags { name }, Get) => self.tags(&name, ctx),
            (Route::Referrers { name, digest }, Get) => self.referrers(&name, &digest, ctx),
            _ => Err(ApiError::new(
                405,
                ErrorCode::Unsupported,
                "the method is not allowed here",
            )),
        }
    }
}
