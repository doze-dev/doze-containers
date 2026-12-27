//! Containers: list, create, inspect, and the calls that move one through its life.

use doze_dockerapi::body::{ContainerCreateRequest, ContainerUpdateRequest};
use doze_dockerapi::route::ListParams;
use doze_dockerapi::{ApiError, Route};
use doze_fs::fs::Fs;
use doze_runspec::{Resources, RestartPolicy};
use serde_json::json;

use super::containerfilter::ContainerFilter;
use super::create::{labels, spec};
use super::{Exchange, api_error, dockers_words, hostoptions, inspect, not_yet, othervolumes};
use crate::state::ContainerRecord;

fn listed<F: Fs>(
    x: &Exchange<'_, F>,
    params: &ListParams,
) -> Result<Vec<ContainerRecord>, ApiError> {
    let engine = x.engine;
    let filter = ContainerFilter::read(engine, &params.filters)?;
    let mut all = engine.list();
    all.retain(|c| {
        let shown = params.all
            || filter.by_status()
            || params.limit.is_some()
            || matches!(inspect::state_word(c), "running" | "paused");
        shown && !crate::build::kit::is_managed(&c.request.labels) && filter.keeps(engine, c)
    });
    if let Some(limit) = params
        .limit
        .and_then(|l| usize::try_from(l).ok())
        .filter(|l| *l > 0)
    {
        all.truncate(limit);
    }
    Ok(all)
}

fn update<F: Fs>(x: &mut Exchange<'_, F>, id: &str) -> Result<(), ApiError> {
    let body: ContainerUpdateRequest = x.parse()?;
    let record = x.engine.inspect(id).map_err(api_error)?;
    let restart = match body
        .restart_policy
        .as_ref()
        .map(|p| (p.name.as_str(), p.maximum_retry_count))
    {
        None | Some(("", _)) => None,
        Some(("no", _)) => Some(RestartPolicy::No),
        Some(("always", _)) => Some(RestartPolicy::Always),
        Some(("unless-stopped", _)) => Some(RestartPolicy::UnlessStopped),
        Some(("on-failure", n)) => Some(RestartPolicy::OnFailure {
            max_retries: u32::try_from(n).unwrap_or(0),
        }),
        Some((other, _)) => {
            return Err(ApiError::BadRequest(format!(
                "invalid restart policy: unknown policy '{other}'; use one of 'no', 'always', 'on-failure', or 'unless-stopped'"
            )));
        }
    };
    let old = &record.request.resources;
    let pick = |new: i64, old: i64| if new == 0 { old } else { new };
    let resources = Resources {
        memory: pick(body.memory, old.memory),
        memory_swap: pick(body.memory_swap, old.memory_swap),
        memory_reservation: pick(body.memory_reservation, old.memory_reservation),
        nano_cpus: pick(body.nano_cpus, old.nano_cpus),
        cpu_shares: pick(body.cpu_shares, old.cpu_shares),
        cpuset_cpus: if body.cpuset_cpus.is_empty() {
            old.cpuset_cpus.clone()
        } else {
            body.cpuset_cpus.clone()
        },
        pids_limit: body.pids_limit.or(old.pids_limit),
        ..old.clone()
    };
    let mut warnings = x
        .engine
        .update(id, restart, Some(resources))
        .map_err(api_error)?;
    // A running container is changed now: the agent writes the cgroup files that differ.
    if x.engine.pid_of(&record.id) != 0 {
        warnings.clear();
        x.engine.update_running(&record.id).map_err(api_error)?;
    }
    x.json(200, &json!({ "Warnings": warnings }))
}

fn create<F: Fs>(
    x: &mut Exchange<'_, F>,
    name: Option<String>,
    platform: Option<&str>,
) -> Result<(), ApiError> {
    let body: ContainerCreateRequest = x.parse()?;
    let raw = serde_json::from_slice(&x.body).unwrap_or_else(|_| json!({}));
    if body.config.image.is_empty() {
        return Err(ApiError::BadRequest("no image specified".to_owned()));
    }
    // `--platform` and an image here of another one: Moby's 404, on which the CLI pulls that platform (which
    // takes the name) and asks again.
    let wanted = platform
        .filter(|p| !p.is_empty())
        .and_then(|p| p.parse::<doze_oci::Platform>().ok());
    if let (Some(wanted), Ok(image)) = (wanted, x.engine.image(&body.config.image))
        && wanted.arch != image.platform.arch
    {
        return Err(ApiError::NotFound(format!(
            "image with reference {} was found but does not match the specified platform: wanted {}/{}, actual: {}/{}",
            body.config.image, wanted.os, wanted.arch, image.platform.os, image.platform.arch
        )));
    }
    let mut spec = spec(name, &body, raw)?;
    let memory = super::system::machine(x.engine).1;
    hostoptions::shared_memory(&body.host_config, memory, &mut spec.request.resources);
    othervolumes::take(x.engine, &body.host_config, &mut spec.request)?;
    othervolumes::label(x.engine, &body.host_config)?;
    let record = x.engine.create(spec).map_err(dockers_words)?;
    let mut warnings = hostoptions::warnings(&body);
    warnings.extend(x.engine.bind_warnings(&record.request));
    x.json(201, &json!({ "Id": record.id, "Warnings": warnings }))
}

/// `docker commit`: 201 and the new image's id.
fn commit<F: Fs>(
    x: &mut Exchange<'_, F>,
    params: doze_dockerapi::route::CommitParams,
) -> Result<(), ApiError> {
    let reference = params.repo.filter(|r| !r.is_empty()).map(|repo| {
        match params.tag.filter(|t| !t.is_empty()) {
            Some(tag) => format!("{repo}:{tag}"),
            None => repo,
        }
    });
    let spec = crate::engine::CommitSpec {
        reference,
        comment: params.comment.unwrap_or_default(),
        author: params.author.unwrap_or_default(),
        pause: params.pause,
        changes: params.changes,
    };
    let id = x
        .engine
        .commit(&params.container, &spec)
        .map_err(api_error)?;
    x.json(201, &json!({ "Id": id.to_string() }))
}

/// A doze stack's container is its stack's to stop, kill, restart and pause (`engine/stacked.rs`): refused here,
/// naming the doze command. A Docker call is never a stack's daemon. Start, unpause and removal are not refused.
fn stack_guard<F: Fs>(
    engine: &std::sync::Arc<crate::engine::Engine<F>>,
    route: &Route,
) -> Result<(), doze_containers_proto::Fault> {
    use crate::engine::Down;
    match route {
        Route::ContainerStop { id, .. } => engine.stack_guard(id, Down::Stop),
        Route::ContainerRestart { id, .. } => engine.stack_guard(id, Down::Restart),
        Route::ContainerPause { id } => engine.stack_guard(id, Down::Pause),
        Route::ContainerKill { id, signal } => {
            engine.stack_guard_signal(id, signal.as_deref().unwrap_or("SIGKILL"))
        }
        _ => Ok(()),
    }
}

/// The calls that move a container and answer nothing: 204.
fn moved<F: Fs>(x: &mut Exchange<'_, F>, route: Route) -> Result<(), ApiError> {
    let engine = x.engine;
    stack_guard(engine, &route).map_err(api_error)?;
    let secs = |timeout: Option<i64>| timeout.and_then(|t| u32::try_from(t).ok());
    match route {
        Route::ContainerStart { id, .. } => {
            let id = engine.resolve(&id).map_err(api_error)?;
            if engine.inspect(&id).map_err(api_error)?.asleep {
                engine
                    .rouse(&id, crate::engine::Trigger::Start)
                    .map_err(api_error)?;
            } else {
                engine.start(&id).map_err(api_error)?;
            }
        }
        Route::ContainerStop { id, params } => drop(
            engine
                .stop_by(
                    &id,
                    secs(params.timeout),
                    Some(docker_verb(&x.head, "stop")),
                )
                .map_err(api_error)?,
        ),
        Route::ContainerRestart { id, params } => drop(
            engine
                .restart_by(
                    &id,
                    secs(params.timeout),
                    Some(docker_verb(&x.head, "restart")),
                )
                .map_err(api_error)?,
        ),
        Route::ContainerKill { id, signal } => engine
            .kill_by(
                &id,
                signal.as_deref().unwrap_or("SIGKILL"),
                Some(docker_verb(&x.head, "kill")),
            )
            .map_err(api_error)?,
        Route::ContainerRemove { id, params } => {
            // One with no record that reads has none to look at here; the removal says so, or knows it.
            if let Ok(record) = engine.inspect(&id)
                && crate::build::kit::is_managed(&record.request.labels)
            {
                return Err(crate::build::kit::refusal(&format!(
                    "container {}",
                    record.name
                )));
            }
            engine
                .remove_by(
                    &id,
                    params.force,
                    params.volumes,
                    Some(docker_verb(&x.head, "rm")),
                )
                .map_err(api_error)?;
        }
        Route::ContainerRename { id, name } => engine.rename(&id, &name).map_err(dockers_words)?,
        Route::ContainerPause { id } => engine.pause(&id, true).map_err(api_error)?,
        Route::ContainerUnpause { id } => engine.pause(&id, false).map_err(api_error)?,
        other => return Err(absent(&other)),
    }
    x.empty(204);
    Ok(())
}

/// The 501 of each call the engine has nothing behind.
fn absent(_route: &Route) -> ApiError {
    not_yet("this call", "nothing in the engine is behind it")
}

pub(super) fn answer<F: Fs>(x: &mut Exchange<'_, F>, route: Route) -> Result<(), ApiError> {
    let engine = x.engine;
    match route {
        Route::ContainerList(params) => {
            let all: Vec<_> = listed(x, &params)?
                .iter()
                .map(|c| inspect::summary(engine, c))
                .collect();
            x.json(200, &all)
        }
        Route::ContainerCreate(params) => create(x, params.name, params.platform.as_deref()),
        Route::ContainerInspect { id, .. } => {
            let record = engine.inspect(&id).map_err(api_error)?;
            x.json(200, &inspect::container(engine, &record))
        }
        Route::ContainerUpdate { id } => update(x, &id),
        Route::Commit(params) => commit(x, params),
        Route::ContainerPrune(filters) => {
            let filter =
                super::imagefilter::PruneFilter::read(&filters, &["label", "label!", "until"])?;
            let stopped: Vec<_> = engine
                .list()
                .into_iter()
                .filter(|c| matches!(inspect::state_word(c), "exited" | "created"))
                .filter(|c| filter.keeps(&labels(c), c.created_ms))
                .filter(|c| !crate::build::kit::is_managed(&c.request.labels))
                .filter(|c| !crate::engine::stacks_own(&c.request.labels))
                .collect();
            // Their anonymous volumes stay, as Docker leaves them: a database that was started without a name for its
            // volume has its data there. `docker volume prune` takes them.
            let mut ids = Vec::new();
            for container in &stopped {
                if super::pruned(engine.remove(&container.id, false, false))?.is_some() {
                    ids.push(container.id.clone());
                }
            }
            x.json(
                200,
                &json!({ "ContainersDeleted": ids, "SpaceReclaimed": 0 }),
            )
        }
        other => moved(x, other),
    }
}

/// Who stopped a container through the Docker API, as `stopped_by` says it: `compose stop` when Compose sent the
/// call (its user agent names it), `docker stop` otherwise.
fn docker_verb(head: &crate::docker::http::Head, verb: &str) -> String {
    let compose = head
        .header("user-agent")
        .is_some_and(|ua| ua.to_ascii_lowercase().contains("compose"));
    format!("{} {verb}", if compose { "compose" } else { "docker" })
}
