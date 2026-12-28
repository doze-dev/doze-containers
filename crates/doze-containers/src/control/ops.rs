//! Each op of the control protocol, mapped onto the engine.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use doze_containers_proto::control::{
    Answer, ContainerStatsView, Create, Event, EventKind, FrameBody, Op, PullProgress, ReadyAsk,
    StatsView,
};
use doze_containers_proto::{ErrorCode, Fault, labels};
use doze_fs::fs::Fs;

use super::{Cancel, Out, done, event_of};
use crate::engine::{CreateSpec, Engine, Ticket};

/// Ops answered from stored state, in milliseconds, without waking anything: answered on the reading thread.
/// Not a create of a container or a volume, which waits while a volume of that name is being removed.
pub(super) fn is_quick(op: &Op) -> bool {
    matches!(
        op,
        Op::EngineStatus
            | Op::ImageList
            | Op::ContainerList
            | Op::ContainerInspect { .. }
            | Op::ContainerLogs { .. }
            | Op::ContainerAttach { .. }
            | Op::VolumeList
            | Op::DiskUsage
            | Op::EngineSettings
            | Op::EngineConfigure(_)
    )
}

pub(super) fn quick<F: Fs>(engine: &Arc<Engine<F>>, op: Op) -> Result<Answer, Fault> {
    Ok(match op {
        Op::EngineStatus => status(engine),
        Op::ImageList => Answer::Images(
            engine
                .images()
                .iter()
                .map(|i| engine.image_view(i))
                .collect(),
        ),
        Op::ContainerList => containers(engine),
        Op::ContainerInspect { container } => {
            Answer::Container(Box::new(engine.view(&engine.inspect(&container)?)))
        }
        Op::ContainerLogs {
            container,
            follow,
            tail,
            timestamps,
        } => {
            let container = engine.resolve(&container)?;
            Answer::Stream(engine.issue(Ticket::Logs {
                container,
                follow,
                tail,
                timestamps,
            })?)
        }
        Op::ContainerAttach { container } => {
            let container = engine.resolve(&container)?;
            Answer::Stream(engine.issue(Ticket::Attach { container })?)
        }
        // Sizes are measured when the VM is awake (asking wakes nothing); asleep, the last ones are kept.
        Op::VolumeList => {
            engine.refresh_disk();
            Answer::Volumes(engine.volume_list())
        }
        Op::DiskUsage => {
            engine.refresh_disk();
            Answer::Disk(engine.disk())
        }
        Op::EngineSettings => Answer::Settings(Box::new(engine.settings_view())),
        Op::EngineConfigure(change) => Answer::Settings(Box::new(engine.configure(*change)?)),
        other => {
            return Err(Fault::new(
                ErrorCode::Internal,
                format!("{other:?} is not answered from stored state"),
            ));
        }
    })
}

/// `container.list`: every container but the engine's own (its builder), which no client is shown.
fn containers<F: Fs>(engine: &Arc<Engine<F>>) -> Answer {
    engine.renew_names();
    Answer::Containers(
        engine
            .list()
            .iter()
            .filter(|c| !labels::is_managed(&c.request.labels))
            .map(|c| engine.view(c))
            .collect(),
    )
}

/// `engine.status`, with the number the next event will get: taken first, so that whatever changes while the
/// view and the lists are read is replayed to a client that subscribes from it.
fn status<F: Fs>(engine: &Arc<Engine<F>>) -> Answer {
    let seq = engine.next_seq();
    let mut view = engine.engine_view();
    view.seq = Some(seq);
    Answer::Engine(view)
}

/// Refuses what the engine runs for itself (its builder and its volume), by name: the control protocol never
/// lists them and never lets a client remove them, as the Docker API does not.
fn refuse_managed<F: Fs>(engine: &Arc<Engine<F>>, op: &Op) -> Result<(), Fault> {
    let (container, volume) = match op {
        Op::ContainerRemove { container, .. } => (Some(container.as_str()), None),
        Op::VolumeRemove { name } => (None, Some(name.as_str())),
        _ => return Ok(()),
    };
    let managed = container
        .and_then(|c| engine.inspect(c).ok())
        .is_some_and(|c| labels::is_managed(&c.request.labels))
        || volume.is_some_and(|v| {
            engine
                .volumes()
                .iter()
                .any(|(r, _)| r.name == v && labels::is_managed(&r.labels))
        });
    if managed {
        let what = container.or(volume).unwrap_or_default();
        return Err(Fault::new(
            ErrorCode::Conflict,
            format!(
                "{what} is the engine's builder for docker build, and stops by itself a minute after a build; to free its cache: docker buildx prune"
            ),
        ));
    }
    Ok(())
}

/// Refuses a stop, sleep or stopping signal of a doze stack's container from anyone but a stack's daemon
/// (`engine/stacked.rs`), naming the doze command. Start, exec and removal are not refused.
fn refuse_stacked<F: Fs>(engine: &Arc<Engine<F>>, op: &Op) -> Result<(), Fault> {
    use crate::engine::Down;
    match op {
        Op::ContainerStop { container, .. } => engine.stack_guard(container, Down::Stop),
        Op::ContainerSleep { container, .. } => engine.stack_guard(container, Down::Sleep),
        Op::ContainerSignal { container, signal } => engine.stack_guard_signal(container, signal),
        _ => Ok(()),
    }
}

/// `container.sleep`.
fn slept<F: Fs>(
    engine: &Arc<Engine<F>>,
    container: &str,
    if_unused: bool,
) -> Result<Answer, Fault> {
    let c = match if_unused {
        true => engine.sleep_if_unused(container)?,
        false => engine.sleep_now(container)?,
    };
    Ok(Answer::Container(Box::new(engine.view(&c))))
}

/// `container.create`.
fn create_container<F: Fs>(engine: &Arc<Engine<F>>, create: Create) -> Result<Answer, Fault> {
    engine.wake_early("control: container.create");
    let spec = CreateSpec {
        name: create.name,
        image: create.image,
        request: create.request,
        sleep: create.sleep,
        stack: create.stack,
        auto_remove: create.auto_remove,
        ..CreateSpec::default()
    };
    let made = engine.create(spec)?;
    Ok(Answer::Container(Box::new(engine.view(&made))))
}

/// `container.start`: one asleep is woken.
fn start_container<F: Fs>(engine: &Arc<Engine<F>>, container: &str) -> Result<Answer, Fault> {
    let id = engine.resolve(container)?;
    let started = if engine.inspect(&id)?.asleep {
        engine.rouse(&id, crate::engine::Trigger::Start)?;
        engine.inspect(&id)?
    } else {
        engine.start(&id)?
    };
    Ok(Answer::Container(Box::new(engine.view(&started))))
}

fn unary<F: Fs>(engine: &Arc<Engine<F>>, op: Op) -> Result<Answer, Fault> {
    refuse_managed(engine, &op)?;
    refuse_stacked(engine, &op)?;
    Ok(match op {
        Op::EngineWake => Answer::Engine(engine.wake()?),
        Op::EngineStop { force, exit } => Answer::Engine(engine.engine_stop(force, exit)?),
        Op::EngineWarm { secs } => Answer::Engine(engine.set_warm(secs)?),
        Op::DiskReclaim { dry_run, volumes } => {
            engine.refresh_disk();
            Answer::Reclaimed(engine.reclaim_disk(dry_run, volumes)?)
        }
        Op::ContainerCreate(create) => create_container(engine, *create)?,
        Op::ImageRemove { image } => engine.remove_image(&image, false).map(|_| done())?,
        Op::ContainerStart { container } => start_container(engine, &container)?,
        Op::ContainerStop {
            container,
            grace_secs,
        } => {
            let by = crate::asker::client();
            Answer::Container(Box::new(
                engine.view(&engine.stop_by(&container, grace_secs, by)?),
            ))
        }
        Op::ContainerSleep {
            container,
            if_unused,
        } => slept(engine, &container, if_unused)?,
        Op::ContainerSignal { container, signal } => engine
            .kill_by(&container, &signal, crate::asker::client())
            .map(|()| done())?,
        Op::ContainerRemove {
            container,
            force,
            volumes,
        } => engine.remove(&container, force, volumes).map(|()| done())?,
        Op::ContainerExec(exec) => {
            let id = engine.exec_create(*exec)?;
            let ticket = engine
                .exec_ticket(&id)
                .ok_or_else(|| Fault::new(ErrorCode::Internal, "the exec vanished"))?;
            engine.issue_as(&ticket, Ticket::Exec { exec: id });
            Answer::Stream(ticket)
        }
        Op::StreamResize { stream, cols, rows } => {
            // An exec is named by its ticket; a container's own terminal by the container.
            let exec = engine.exec_by_ticket(&stream);
            match exec {
                Some(exec) => engine.resize(&exec, true, cols, rows).map(|()| done())?,
                None => engine
                    .resize(&stream.0, false, cols, rows)
                    .map(|()| done())?,
            }
        }
        Op::VolumeCreate { name, labels } => {
            let record =
                engine.volume_create(Some(name), labels, std::collections::BTreeMap::new())?;
            Answer::Volume(Engine::<F>::volume_view(&record, Vec::new()))
        }
        Op::VolumeRemove { name } => engine.volume_remove(&name).map(|()| done())?,
        op @ (Op::ContainerFiles { .. } | Op::ContainerRead { .. }) => browse(engine, op)?,
        other => {
            return Err(Fault::new(
                ErrorCode::Internal,
                format!("{other:?} has no handler"),
            ));
        }
    })
}

/// `container.files` and `container.read`: a container's files as a person browses them.
fn browse<F: Fs>(engine: &Arc<Engine<F>>, op: Op) -> Result<Answer, Fault> {
    Ok(match op {
        Op::ContainerFiles {
            container,
            path,
            most,
            wake,
        } => Answer::Files(engine.browse_dir(&container, &path, most, wake)?),
        Op::ContainerRead {
            container,
            path,
            offset,
            length,
            wake,
        } => Answer::Chunk(engine.browse_read(&container, &path, (offset, length), wake)?),
        other => {
            return Err(Fault::new(
                ErrorCode::Internal,
                format!("{other:?} is not about files"),
            ));
        }
    })
}

/// `stats`: a sample of every running container each `interval_ms` while the VM is awake; while it sleeps, nothing
/// is asked and nothing is sent. CPU percent is from this stream's own previous sample of each container.
pub(super) fn stats<F: Fs>(
    engine: &Arc<Engine<F>>,
    out: &Out,
    id: u64,
    interval_ms: Option<u32>,
    cancelled: &Arc<Cancel>,
) {
    let every = Duration::from_millis(u64::from(interval_ms.unwrap_or(1000).max(250)));
    out.frame(id, FrameBody::Ok(done()));
    let mut before: HashMap<String, (u64, std::time::Instant)> = HashMap::new();
    let mut seq = 0;
    // The cancel wakes whichever of the two waits below this thread is in.
    let waker = Arc::clone(engine);
    cancelled.then(move || waker.wake_waiters());
    // One sleep per sample, which the cancel ends at once.
    while !cancelled.wait(every) {
        #[cfg(test)]
        crate::testkit::wakes::woke(engine, "stats");
        let Some(mut all) = engine.stats_all() else {
            before.clear();
            // The VM sleeps: there is nothing to sample until it is up again, and nothing to wake for.
            let over = Arc::clone(cancelled);
            engine.wait_while_not(move |inner| inner.agent.is_some() || over.is_set());
            continue;
        };
        all.sort_by(|a, b| a.container.cmp(&b.container));
        let now = std::time::Instant::now();
        let containers = all
            .into_iter()
            .map(|s| {
                let cpu_percent = before.get(&s.container).and_then(|(usec, at)| {
                    let wall = now.duration_since(*at).as_micros();
                    let used = s.cpu_usec.checked_sub(*usec)?;
                    #[allow(clippy::cast_precision_loss)] // WHY: a percentage for a person
                    (wall > 0).then(|| used as f64 * 100.0 / wall as f64)
                });
                before.insert(s.container.clone(), (s.cpu_usec, now));
                ContainerStatsView {
                    id: s.container,
                    memory_bytes: s.memory_bytes,
                    cpu_usec: s.cpu_usec,
                    cpu_percent,
                    pids: s.pids,
                    net_rx_bytes: s.rx_bytes,
                    net_tx_bytes: s.tx_bytes,
                }
            })
            .collect::<Vec<_>>();
        before.retain(|id, _| containers.iter().any(|c| c.id == *id));
        seq += 1;
        let event = Event {
            seq,
            at_ms: crate::util::now_ms(),
            kind: EventKind::Stats(StatsView {
                containers,
                footprint_bytes: engine.footprint(),
            }),
        };
        if !out.frame(id, FrameBody::Event(event)) {
            return;
        }
    }
    out.frame(id, FrameBody::End {});
}

/// `container.ready`: the wait, which the request's cancel (or the end of its connection) ends.
fn ready<F: Fs>(
    engine: &Arc<Engine<F>>,
    container: &str,
    by: Option<&ReadyAsk>,
    cancelled: &Arc<Cancel>,
) -> FrameBody {
    if let Some(Err(fault)) = by.map(|by| engine.ask_ready(container, by)) {
        return FrameBody::Err(fault);
    }
    let waker = Arc::clone(engine);
    cancelled.then(move || waker.wake_waiters());
    match engine.wait_ready(container, &|| cancelled.is_set()) {
        Ok((record, ready)) => {
            // The view is made a moment later, when the run may have ended: what was waited for is the outcome.
            let mut view = engine.view(&record);
            view.ready = Some(ready);
            FrameBody::Ok(Answer::Container(Box::new(view)))
        }
        Err(fault) => FrameBody::Err(fault),
    }
}

/// Ops that may take time or are streams: on a thread of their own.
pub(super) fn slow<F: Fs>(
    engine: &Arc<Engine<F>>,
    out: &Out,
    id: u64,
    op: Op,
    cancelled: &Arc<Cancel>,
) {
    match op {
        Op::Events { since, stock } => {
            let (past, live, number) = engine.subscribe_numbered(since);
            // The cancel ends the subscription, which ends the `recv` below: nothing here wakes to look.
            let ender = Arc::clone(engine);
            cancelled.then(move || ender.unsubscribe(number));
            // The stock's events go only to a client that asked: one that does not know them is never sent them.
            let told = |h: &crate::state::Happening| {
                event_of(engine, h).filter(|e| stock || !e.kind.is_stock())
            };
            out.frame(id, FrameBody::Ok(done()));
            for event in past.iter().filter_map(&told) {
                out.frame(id, FrameBody::Event(event));
            }
            while let Ok(happening) = live.recv() {
                #[cfg(test)]
                crate::testkit::wakes::woke(engine, "events");
                let sent = !cancelled.is_set()
                    && told(&happening).is_none_or(|event| out.frame(id, FrameBody::Event(event)));
                if !sent {
                    break;
                }
            }
            engine.unsubscribe(number);
            out.frame(id, FrameBody::End {});
        }
        Op::ImagePull {
            reference,
            platform,
        } => {
            out.frame(id, FrameBody::Ok(done()));
            let mut seq = 0;
            let login = doze_dockerapi::body::RegistryAuth::Anonymous;
            let pulled = engine.pull_until(&reference, platform, &login, cancelled, &mut |step| {
                seq += 1;
                let event = doze_containers_proto::control::Event {
                    seq,
                    at_ms: crate::util::now_ms(),
                    kind: doze_containers_proto::control::EventKind::Pull(
                        step.progress(Some(reference.clone())),
                    ),
                };
                out.frame(id, FrameBody::Event(event));
            });
            match pulled {
                Ok(image) => {
                    let ready = PullProgress::Ready(engine.image_view(&image));
                    let event = doze_containers_proto::control::Event {
                        seq: seq + 1,
                        at_ms: crate::util::now_ms(),
                        kind: doze_containers_proto::control::EventKind::Pull(ready),
                    };
                    out.frame(id, FrameBody::Event(event));
                    out.frame(id, FrameBody::End {});
                }
                Err(fault) => {
                    out.frame(id, FrameBody::Err(fault));
                }
            }
        }
        Op::ContainerReady { container, by } => {
            out.frame(id, ready(engine, &container, by.as_ref(), cancelled));
        }
        other => {
            let body = match unary(engine, other) {
                Ok(answer) => FrameBody::Ok(answer),
                Err(fault) => FrameBody::Err(fault),
            };
            out.frame(id, body);
        }
    }
}
