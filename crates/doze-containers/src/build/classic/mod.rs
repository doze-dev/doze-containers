//! Moby's classic builder (`POST /build` without BuildKit: `DOCKER_BUILDKIT=0 docker build`, Compose's classic
//! builder, the API clients that send a context and read JSON lines), done with what the engine has: containers
//! for RUN (create, start, the log, wait, the writable layer as `docker commit` reads it), and layers made on the
//! Mac for COPY, ADD and WORKDIR, written to the blob store and converted as a loaded image's are.
//!
//! What a client sees is Moby's (29.5.2 was the oracle): the `Step N/M :` lines, ` ---> Running in`, ` ---> Using
//! cache`, `Removed intermediate container`, the `aux` id of each stage, `Successfully built` and `tagged`, the
//! errors' words; the image config, its history (`#(nop)` lines, `|N args` before a RUN, `COPY file:<sum> in`);
//! the cache keyed as Moby keys it. Where Moby's classic builder refuses (`--mount`, `--chmod`) this one does what
//! BuildKit does, short of what needs a session (secrets, SSH, bind mounts of the context). Heredocs and ADD of a
//! URL are refused by name. Still unlike Moby: the id in a metadata step's `Running in <id>` names no container.

mod builder;
mod cache;
mod context;
mod copy;
mod copystep;
mod dockerfile;
mod gofmt;
mod ignore;
mod image;
mod pull;
mod run;
#[cfg(test)]
mod samples;
mod steps;
#[cfg(test)]
mod tests;
mod tree;
mod words;

use std::io::Read;
use std::sync::Arc;

use doze_dockerapi::ApiError;
use doze_dockerapi::route::BuildParams;
use doze_dockerapi::stream::{ErrorDetail, ProgressMessage};
use doze_fs::fs::Fs;

pub use image::{INTERMEDIATE, is_intermediate, only_intermediate};

/// Takes the build cache's entries for images that were deleted (config digests) out of its file.
pub(crate) fn forget_cached<F: doze_fs::fs::Fs>(
    fs: &F,
    state: &std::path::Path,
    images: &[String],
) {
    cache::forget(fs, state, images);
}

/// Empties the build cache's file (`docker builder prune -a`).
pub(crate) fn forget_all_cached<F: doze_fs::fs::Fs>(fs: &F, state: &std::path::Path) {
    cache::forget_all(fs, state);
}

use crate::docker::Exchange;
use crate::engine::Engine;

/// Seconds since the epoch, for the directories a step makes.
pub(crate) fn now_secs() -> i64 {
    i64::try_from(crate::util::now_ms() / 1000).unwrap_or(0)
}

fn request_of(params: &BuildParams) -> Result<builder::Request, ApiError> {
    let platform = params
        .platform
        .as_deref()
        .filter(|p| !p.is_empty())
        .map(str::parse)
        .transpose()
        .map_err(|e: doze_oci::Error| ApiError::BadRequest(e.to_string()))?;
    Ok(builder::Request {
        tags: params.tags.clone(),
        labels: params.labels.clone().into_iter().collect(),
        build_args: params.build_args.clone(),
        quiet: params.quiet,
        no_cache: params.no_cache,
        pull: params.pull,
        rm: params.rm,
        force_rm: params.force_rm,
        target: params.target.clone(),
        platform,
        network_mode: params.network_mode.clone().filter(|n| !n.is_empty()),
        logins: std::collections::BTreeMap::new(),
    })
}

/// The error line of a failed build: Moby's message, with the exit code of a RUN that failed.
fn error_line(failure: &builder::Failure) -> ProgressMessage {
    let mut message = ProgressMessage::error(&failure.message);
    message.error_detail = Some(ErrorDetail {
        code: failure.code,
        message: failure.message.clone(),
    });
    message
}

#[cfg(test)]
/// A whole build on `engine` from a context tar: the progress lines go to `out`. Answers the image made, or
/// the step that failed (its error line sent already).
///
/// # Errors
/// What Moby refuses before it streams: a context or Dockerfile it cannot read, a target that is not there.
pub(crate) fn build<F: Fs>(
    engine: &Arc<Engine<F>>,
    request: &builder::Request,
    dockerfile_name: Option<&str>,
    context: &[u8],
    out: &mut dyn std::io::Write,
    gone: &dyn Fn() -> bool,
) -> Result<Result<doze_oci::Digest, builder::Failure>, ApiError> {
    let (file, tree) = prepare(request, dockerfile_name, context)?;
    Ok(run(engine, request, &file, tree, out, (gone, None)))
}

fn run<F: Fs>(
    engine: &Arc<Engine<F>>,
    request: &builder::Request,
    file: &dockerfile::Dockerfile,
    tree: tree::Tree,
    out: &mut dyn std::io::Write,
    (gone, client): (&dyn Fn() -> bool, Option<&std::os::unix::net::UnixStream>),
) -> Result<doze_oci::Digest, builder::Failure> {
    let mut builder = builder::Builder {
        engine,
        out,
        gone,
        client,
        request,
        context: tree,
        escape: file.escape,
        cache: cache::Cache::open(&engine.fs, &engine.config.state()),
        step: 0,
        total: 0,
        done: Vec::new(),
        meta: std::collections::BTreeMap::new(),
        referenced: std::collections::BTreeSet::new(),
    };
    let built = builder
        .build(file)
        .and_then(|id| builder.conclude(&id).map(|()| id));
    if let Err(failure) = &built {
        builder.send(&error_line(failure));
    }
    built
}

/// The context read, the Dockerfile parsed and its stages planned: what fails here is answered before the stream
/// starts, as Moby does (a 400 for a Dockerfile it cannot read, a 500 for one it cannot find).
fn prepare(
    request: &builder::Request,
    name: Option<&str>,
    context: &[u8],
) -> Result<(dockerfile::Dockerfile, tree::Tree), ApiError> {
    let mut tree = context::read(context).map_err(ApiError::BadRequest)?;
    let text = context::dockerfile(&tree, name).map_err(ApiError::Internal)?;
    let file = dockerfile::parse(&text).map_err(|e| ApiError::BadRequest(e.to_string()))?;
    builder::plan(request, &file).map_err(|f| ApiError::BadRequest(f.message))?;
    context::apply_ignore(&mut tree);
    Ok((file, tree))
}

/// `POST /build`.
///
/// # Errors
/// What is refused before the build begins.
pub(crate) fn answer<F: Fs>(x: &mut Exchange<'_, F>, params: BuildParams) -> Result<(), ApiError> {
    if params.version.as_deref() == Some("2") {
        return Err(ApiError::NotImplemented(
            "Doze Containers runs BuildKit builds through buildx's docker-container driver: \
             `docker buildx create --name doze --driver docker-container --use`, then `docker buildx build`"
                .to_owned(),
        ));
    }
    if params.remote.as_deref().is_some_and(|r| !r.is_empty()) {
        return Err(ApiError::NotImplemented(
            "Doze Containers' legacy builder takes the context uploaded, not a remote one (git or URL): \
             clone or download it, then build the directory"
                .to_owned(),
        ));
    }
    let mut request = request_of(&params)?;
    request.logins = crate::docker::build_logins(&x.head)?;
    let Some(mut conn) = x.conn.take() else {
        return Ok(());
    };
    let (body, whole) = {
        let mut body = conn
            .body(&x.head)
            .map_err(|e| ApiError::BadRequest(e.to_string()))?;
        let mut bytes = Vec::new();
        let read = (&mut body)
            .take(context::MAX_BYTES + 1)
            .read_to_end(&mut bytes);
        (read.map(|_| bytes), body.drain(1 << 20))
    };
    if whole {
        x.conn = Some(conn);
    }
    let body = body
        .map_err(|e| ApiError::BadRequest(format!("the build context could not be read: {e}")))?;
    if body.len() as u64 > context::MAX_BYTES {
        return Err(ApiError::BadRequest(
            "the build context is larger than 4 GiB: leave out what the build does not need with .dockerignore"
                .to_owned(),
        ));
    }
    let (file, tree) = prepare(&request, params.dockerfile.as_deref(), &body)?;
    drop(body);
    let engine = x.engine;
    let mut tree = Some(tree);
    x.stream("application/json", |out, probe| {
        let gone = || crate::docker::http::peer_gone(probe);
        let _ = run(
            engine,
            &request,
            &file,
            tree.take().unwrap_or_default(),
            out,
            (&gone, Some(probe)),
        );
        Ok(())
    });
    Ok(())
}
