//! Images: pull with Docker's progress lines, list, inspect, history, tag, remove.

use std::io::Write;

use doze_dockerapi::stream::ProgressMessage;
use doze_dockerapi::{ApiError, Route};
use doze_fs::fs::Fs;
use serde_json::{Value, json};

use super::{Exchange, api_error, inspect};
use crate::engine::PullEvent;

fn short(digest: &doze_oci::Digest) -> String {
    digest.hex().get(..12).unwrap_or_default().to_owned()
}

fn line(event: &PullEvent) -> Option<ProgressMessage> {
    let PullEvent::Layer {
        digest,
        state,
        bytes,
    } = event
    else {
        return None;
    };
    let id = short(digest);
    let total = i64::try_from(*bytes).unwrap_or(0);
    Some(match *state {
        "cached" => ProgressMessage::layer_status(&id, "Already exists"),
        "fetching" => ProgressMessage::layer_progress(&id, "Downloading", 0, total),
        "fetched" => ProgressMessage::layer_status(&id, "Download complete"),
        "converting" => ProgressMessage::layer_progress(&id, "Extracting", 0, total),
        _ => ProgressMessage::layer_status(&id, "Pull complete"),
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
    let had = engine.image(&reference.to_string()).ok().map(|i| i.digest);
    let familiar = reference.familiar();
    x.stream("application/json", |out, _| {
        let tag = reference
            .tag()
            .map_or_else(|| reference.manifest_id(), str::to_owned);
        let mut first =
            ProgressMessage::status(&format!("Pulling from {}", reference.repository()));
        first.id = tag;
        out.write_all(&first.to_line())?;
        out.flush()?;
        let mut failed = None;
        let pulled = engine.pull(&reference.to_string(), platform, &mut |event| {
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
            Err(fault) => ProgressMessage::error(&fault.message),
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
            json!({ "Id": "<missing>", "Created": 0, "CreatedBy": step.get("created_by").cloned().unwrap_or_else(|| json!("")),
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

fn list<F: Fs>(x: &mut Exchange<'_, F>, filters: &doze_dockerapi::Filters) -> Result<(), ApiError> {
    let engine = x.engine;
    let wanted = |tags: &[String]| {
        let named = |want: &String| {
            tags.iter()
                .any(|t| t == want || t.split(':').next() == Some(want.as_str()))
        };
        (filters.get("reference").is_empty() || filters.get("reference").iter().any(named))
            && filters
                .get("dangling")
                .first()
                .is_none_or(|d| (d == "true") == tags.is_empty())
    };
    let all: Vec<Value> = engine
        .images()
        .iter()
        .filter(|i| wanted(&inspect::names(i).0))
        .map(|i| inspect::image_summary(engine, i))
        .collect();
    x.json(200, &all)
}

fn remove<F: Fs>(x: &mut Exchange<'_, F>, name: &str, force: bool) -> Result<(), ApiError> {
    let done = x.engine.remove_image(name, force).map_err(api_error)?;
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
    let all = filters
        .get("dangling")
        .first()
        .is_some_and(|d| d == "false" || d == "0");
    let used: Vec<_> = engine
        .list()
        .iter()
        .map(|c| c.image_digest.clone())
        .collect();
    let mut deleted = Vec::new();
    for image in engine.images() {
        if !used.contains(&image.digest) && (all || image.references.is_empty()) {
            let done = engine
                .remove_image(&image.digest.to_string(), false)
                .map_err(api_error)?;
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

pub(super) fn answer<F: Fs>(x: &mut Exchange<'_, F>, route: Route) -> Result<(), ApiError> {
    let engine = x.engine;
    match route {
        Route::ImageCreate(params) => pull(x, &params),
        Route::ImageList(params) => list(x, &params.filters),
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
        Route::ImageRemove { name, params } => remove(x, &name, params.force),
        Route::ImagePrune(filters) => prune(x, &filters),
        _ => Err(super::not_yet(
            "this call",
            "nothing in the engine is behind it",
        )),
    }
}
