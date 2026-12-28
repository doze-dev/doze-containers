//! Images: pull with Docker's progress lines, list, inspect, history, tag, remove.

use std::io::Write;

use doze_dockerapi::stream::ProgressMessage;
use doze_dockerapi::{ApiError, Route};
use doze_fs::fs::Fs;
use serde_json::{Value, json};

use super::{Exchange, api_error, inspect};
use crate::engine::{LayerStep, PullEvent};

fn short(digest: &doze_oci::Digest) -> String {
    digest.hex().get(..12).unwrap_or_default().to_owned()
}

/// A layer's step of a pull as Docker's progress line; a pull's other events have none. The one wording, for
/// `docker pull` and for a classic build's `FROM`.
pub(crate) fn line(event: &PullEvent) -> Option<ProgressMessage> {
    let PullEvent::Layer {
        digest,
        state,
        done,
        size,
    } = event
    else {
        return None;
    };
    let id = short(digest);
    let [done, total] = [*done, *size].map(|bytes| i64::try_from(bytes).unwrap_or(0));
    Some(match *state {
        LayerStep::Cached => ProgressMessage::layer_status(&id, "Already exists"),
        LayerStep::Fetching => ProgressMessage::layer_progress(&id, "Downloading", done, total),
        LayerStep::Fetched => ProgressMessage::layer_status(&id, "Download complete"),
        LayerStep::Converting => ProgressMessage::layer_progress(&id, "Extracting", 0, total),
        LayerStep::Done => ProgressMessage::layer_status(&id, "Pull complete"),
    })
}

fn pull<F: Fs>(
    x: &mut Exchange<'_, F>,
    params: &doze_dockerapi::route::ImageCreateParams,
) -> Result<(), ApiError> {
    if params.from_src.is_some() {
        return Err(super::not_yet(
            "image import",
            "the engine's image store only pulls",
        ));
    }
    let reference = params.reference()?;
    let platform = params
        .platform
        .as_deref()
        .filter(|p| !p.is_empty())
        .map(str::parse)
        .transpose()
        .map_err(|e: doze_oci::Error| ApiError::BadRequest(e.to_string()))?;
    let engine = x.engine;
    // What the client holds for this registry, for this one pull. It is never kept, logged or told.
    let login = super::login(&x.head)?;
    let had = engine.image(&reference.to_string()).ok().map(|i| i.digest);
    let familiar = reference.familiar();
    x.stream("application/json", |out, client| {
        let tag = reference
            .tag()
            .map_or_else(|| reference.manifest_id(), str::to_owned);
        let mut first =
            ProgressMessage::status(&format!("Pulling from {}", reference.repository()));
        first.id = tag;
        out.write_all(&first.to_line())?;
        out.flush()?;
        let mut failed = None;
        let (quit, _watch) = super::gone::cancel_of(client);
        let name = reference.to_string();
        let pulled = engine.pull_until(&name, platform, &login, &quit, &mut |event| {
            if let (Some(message), None) = (line(&event), &failed) {
                failed = out
                    .write_all(&message.to_line())
                    .and_then(|()| out.flush())
                    .err();
            }
        });
        let last = match pulled {
            Ok(image) => {
                out.write_all(
                    &ProgressMessage::status(&format!("Digest: {}", image.top)).to_line(),
                )?;
                let fresh = had.as_ref() != Some(&image.digest);
                let word = if fresh {
                    "Downloaded newer image for"
                } else {
                    "Image is up to date for"
                };
                ProgressMessage::status(&format!("Status: {word} {familiar}"))
            }
            Err(fault) => ProgressMessage::error(&super::said(&fault)),
        };
        out.write_all(&last.to_line())
    });
    Ok(())
}

fn history<F: Fs>(x: &mut Exchange<'_, F>, name: &str) -> Result<(), ApiError> {
    let image = x.engine.image(name).map_err(api_error)?;
    let raw: Value = x
        .engine
        .blob(&image.config)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();
    let steps = raw
        .get("history")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut layers = image.layers.iter();
    let (tags, _) = inspect::names(&image);
    let mut out: Vec<Value> = steps
        .iter()
        .map(|step| {
            let empty = step.get("empty_layer").and_then(Value::as_bool).unwrap_or(false);
            let size = if empty { 0 } else { layers.next().map_or(0, |l| l.image_bytes) };
            // The step's time, as Docker shows it (seconds); 0 when the config has none.
            let now = doze_dockerapi::parse::Timestamp::from_nanos(0);
            let created = step
                .get("created")
                .and_then(Value::as_str)
                .and_then(|t| doze_dockerapi::parse::parse_timestamp(t, now).ok())
                .map_or(0, |t| t.secs);
            json!({ "Id": "<missing>", "Created": created, "CreatedBy": step.get("created_by").cloned().unwrap_or_else(|| json!("")),
                "Tags": null, "Size": size, "Comment": step.get("comment").cloned().unwrap_or_else(|| json!("")) })
        })
        .collect();
    out.reverse();
    if let Some(top) = out.first_mut().and_then(Value::as_object_mut) {
        top.insert("Id".into(), json!(image.config.to_string()));
        top.insert("Tags".into(), json!(tags));
    }
    x.json(200, &out)
}

fn list<F: Fs>(
    x: &mut Exchange<'_, F>,
    filters: &doze_dockerapi::Filters,
    intermediate_too: bool,
) -> Result<(), ApiError> {
    let engine = x.engine;
    let filter = super::imagefilter::ImageFilter::for_list(filters)?;
    let all: Vec<Value> = engine
        .images()
        .iter()
        // A classic build's intermediate images are listed with `-a` only, as Moby lists them.
        .filter(|i| intermediate_too || !crate::build::classic::only_intermediate(i))
        .filter(|i| {
            let tags = inspect::names(i).0;
            filter.dangling().is_none_or(|d| d == i.is_dangling())
                && filter.keeps(&tags, &labels_of(engine, i), i.pulled_ms)
        })
        .map(|i| inspect::image_summary(engine, i))
        .collect();
    x.json(200, &all)
}

/// An image's labels, from its config; none when the config cannot be read.
fn labels_of<F: Fs>(
    engine: &crate::engine::Engine<F>,
    image: &crate::state::ImageRecord,
) -> std::collections::BTreeMap<String, String> {
    engine
        .config_of(image)
        .map(|c| c.config.labels.clone())
        .unwrap_or_default()
}

fn remove<F: Fs>(
    x: &mut Exchange<'_, F>,
    name: &str,
    force: bool,
    prune: bool,
) -> Result<(), ApiError> {
    let done = x
        .engine
        .remove_image_pruning(name, force, prune)
        .map_err(api_error)?;
    let untagged = |what: &String| {
        let shown = what
            .parse::<doze_oci::Reference>()
            .map_or_else(|_| what.clone(), |r| r.familiar());
        if shown.contains(':') {
            shown
        } else {
            format!("{shown}:latest")
        }
    };
    let listed: Vec<Value> = done
        .iter()
        .map(|(deleted, what)| {
            if *deleted {
                json!({ "Deleted": what })
            } else {
                json!({ "Untagged": untagged(what) })
            }
        })
        .collect();
    x.json(200, &listed)
}

fn prune<F: Fs>(
    x: &mut Exchange<'_, F>,
    filters: &doze_dockerapi::Filters,
) -> Result<(), ApiError> {
    let engine = x.engine;
    let filter = super::imagefilter::ImageFilter::for_prune(filters)?;
    // Without `dangling` a prune is of untagged images; `dangling=false` is of every unused one.
    let all = filter.dangling() == Some(false);
    let used: Vec<_> = engine
        .list()
        .iter()
        .map(|c| c.image_digest.clone())
        .collect();
    let mut deleted = Vec::new();
    for image in engine.images() {
        let keeps = filter.keeps(
            &inspect::names(&image).0,
            &labels_of(engine, &image),
            image.pulled_ms,
        );
        if !used.contains(&image.digest) && (all || image.is_dangling()) && keeps {
            let removed = engine.remove_image(&image.digest.to_string(), false);
            let Some(done) = super::pruned(removed)? else {
                continue;
            };
            deleted.extend(done.into_iter().map(|(gone, what)| {
                if gone {
                    json!({ "Deleted": what })
                } else {
                    json!({ "Untagged": what })
                }
            }));
        }
    }
    x.json(
        200,
        &json!({ "ImagesDeleted": deleted, "SpaceReclaimed": 0 }),
    )
}

/// `docker builder prune` (`POST /build/prune`): the classic builder's cache entries, as Moby answers it
/// (`CachesDeleted`, `SpaceReclaimed`). The filters BuildKit takes are taken; `until` and `id` select, the rest
/// (`parent`, `type`, `description`, `inuse`, `shared`, `private`) say nothing of this cache and select all.
fn build_prune<F: Fs>(
    x: &mut Exchange<'_, F>,
    params: &doze_dockerapi::route::BuildPruneParams,
) -> Result<(), ApiError> {
    const KNOWN: [&str; 8] = [
        "until",
        "id",
        "parent",
        "type",
        "description",
        "inuse",
        "shared",
        "private",
    ];
    if let Some(other) = params.filters.keys().find(|k| !KNOWN.contains(k)) {
        return Err(ApiError::bad_request(format!("invalid filter '{other}'")));
    }
    let now = doze_dockerapi::parse::Timestamp::from_nanos(
        i64::try_from(crate::util::now_nanos()).unwrap_or(i64::MAX),
    );
    let older_than_ms = match params.filters.get("until").first() {
        Some(until) => {
            let at = doze_dockerapi::parse::parse_timestamp(until, now)?;
            Some(u64::try_from(at.as_nanos() / 1_000_000).unwrap_or(0))
        }
        None => None,
    };
    let keep = [params.keep_storage, params.max_used_space]
        .into_iter()
        .flatten()
        .filter(|bytes| *bytes > 0)
        .min();
    let prune = crate::engine::BuildCachePrune {
        all: params.all,
        older_than_ms,
        ids: params.filters.get("id").to_vec(),
        keep_bytes: keep.and_then(|b| u64::try_from(b).ok()),
    };
    let (mut deleted, mut freed) = x.engine.prune_build_cache(&prune).map_err(api_error)?;
    // BuildKit's cache too (`docker system prune`, `docker builder prune` without buildx): its records, and what
    // they held.
    for gone in x
        .engine
        .builder_prune_for_docker(params.all)
        .map_err(api_error)?
    {
        freed += gone.bytes;
        deleted.push(gone.id);
    }
    x.json(
        200,
        &json!({ "CachesDeleted": deleted, "SpaceReclaimed": freed }),
    )
}

/// `docker push`: the engine sends an image it has to its registry, with the login the client sent for it.
fn push<F: Fs>(x: &mut Exchange<'_, F>, name: String, tag: Option<String>) -> Result<(), ApiError> {
    let engine = x.engine;
    let target = match tag.filter(|t| !t.is_empty()) {
        Some(tag) => format!("{name}:{tag}"),
        None => name,
    };
    engine.image(&target).map_err(api_error)?;
    let login = super::login(&x.head)?;
    x.stream("application/json", |out, _| {
        out.write_all(
            &ProgressMessage::status(&format!(
                "The push refers to repository [{}]",
                target.rsplit_once(':').map_or(target.as_str(), |(r, _)| r)
            ))
            .to_line(),
        )?;
        let mut lines = Vec::new();
        let pushed = engine.push_as(&target, &login, &mut |event| {
            lines.push(match event {
                crate::engine::PushEvent::Exists(d) => {
                    ProgressMessage::layer_status(&short(&d), "Layer already exists")
                }
                crate::engine::PushEvent::Mounted(d, from) => {
                    ProgressMessage::layer_status(&short(&d), &format!("Mounted from {from}"))
                }
                crate::engine::PushEvent::Pushed(d) => {
                    ProgressMessage::layer_status(&short(&d), "Pushed")
                }
                crate::engine::PushEvent::Manifest(d, size) => ProgressMessage::status(&format!(
                    "{}: digest: {d} size: {size}",
                    target.rsplit_once(':').map_or("latest", |(_, t)| t)
                )),
            });
        });
        for line in &lines {
            out.write_all(&line.to_line())?;
        }
        match pushed {
            Ok(_) => Ok(()),
            Err(fault) => out.write_all(&ProgressMessage::error(&super::said(&fault)).to_line()),
        }
    });
    Ok(())
}

/// `docker load`: the archive is read from the client as it comes; each image in it becomes runnable.
fn load<F: Fs>(x: &mut Exchange<'_, F>, quiet: bool) -> Result<(), ApiError> {
    let Some(mut conn) = x.conn.take() else {
        return Ok(());
    };
    let (loaded, whole) = {
        let mut body = conn
            .body(&x.head)
            .map_err(|e| ApiError::BadRequest(e.to_string()))?;
        let loaded = x.engine.load(&mut body);
        (loaded, body.drain(1 << 20))
    };
    if whole {
        x.conn = Some(conn);
    }
    let loaded = loaded.map_err(api_error)?;
    let shown = |name: &String| {
        name.parse::<doze_oci::Reference>()
            .map_or_else(|_| name.clone(), |r| r.familiar())
    };
    let lines: Vec<u8> = loaded
        .iter()
        .flat_map(|n| ProgressMessage::stream(&format!("Loaded image: {}\n", shown(n))).to_line())
        .collect();
    let _ = quiet;
    x.stream("application/json", |out, _| out.write_all(&lines));
    Ok(())
}

pub(super) fn answer<F: Fs>(x: &mut Exchange<'_, F>, route: Route) -> Result<(), ApiError> {
    let engine = x.engine;
    match route {
        Route::ImageCreate(params) => pull(x, &params),
        Route::ImageList(params) => list(x, &params.filters, params.all),
        Route::ImageInspect { name, .. } => {
            let image = engine.image(&name).map_err(api_error)?;
            x.json(200, &inspect::image(engine, &image))
        }
        Route::ImageHistory { name, .. } => history(x, &name),
        Route::ImageTag { name, params } => {
            let repo = params.repo.unwrap_or_default();
            let target = match params.tag.filter(|t| !t.is_empty()) {
                Some(tag) => format!("{repo}:{tag}"),
                None => repo,
            };
            engine.tag(&name, &target).map_err(api_error)?;
            x.empty(201);
            Ok(())
        }
        Route::ImageRemove { name, params } => remove(x, &name, params.force, !params.no_prune),
        Route::ImagePrune(filters) => prune(x, &filters),
        Route::BuildPrune(params) => build_prune(x, &params),
        Route::ImageGet(params) => {
            let names = params.names.clone();
            for name in &names {
                engine.image(name).map_err(api_error)?;
            }
            x.stream("application/x-tar", |out, _| {
                engine
                    .save(&names, out)
                    .map_err(|f| std::io::Error::other(f.message))
            });
            Ok(())
        }
        Route::ImageLoad(params) => load(x, params.quiet),
        Route::ImagePush { name, params } => push(x, name, params.tag),
        Route::DistributionInspect { name } => {
            // as Docker: a header that does not decode is no login, not an error
            let login =
                super::login(&x.head).unwrap_or(doze_dockerapi::body::RegistryAuth::Anonymous);
            let found = engine.distribution(&name, &login).map_err(api_error)?;
            x.json(200, &found)
        }
        _ => Err(super::not_yet(
            "this call",
            "nothing in the engine is behind it",
        )),
    }
}
