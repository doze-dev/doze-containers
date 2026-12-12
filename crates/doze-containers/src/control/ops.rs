//! Each op of the control protocol, mapped onto the engine.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use doze_containers_proto::control::{
    Answer, ContainerStatsView, Event, EventKind, FrameBody, Op, PullProgress, StatsView,
};
use doze_containers_proto::{ErrorCode, Fault};
use doze_fs::fs::Fs;

use super::{Out, done, event_of};
use crate::engine::{CreateSpec, Engine, Ticket};

/// Ops answered from stored state, in milliseconds, without waking anything: answered on the reading thread.
pub(super) fn is_quick(op: &Op) -> bool {
    matches!(
        op,
        Op::EngineStatus
            | Op::ImageList
            | Op::ContainerCreate(_)
            | Op::ContainerList
            | Op::ContainerInspect { .. }
            | Op::ContainerLogs { .. }
            | Op::ContainerAttach { .. }
            | Op::VolumeCreate { .. }
            | Op::VolumeList
            | Op::DiskUsage
    )
}

pub(super) fn quick<F: Fs>(engine: &Arc<Engine<F>>, op: Op) -> Result<Answer, Fault> {
    Ok(match op {
        Op::EngineStatus => Answer::Engine(engine.engine_view()),
        Op::ImageList => Answer::Images(
            engine
                .images()
                .iter()
                .map(|i| engine.image_view(i))
                .collect(),
        ),
        Op::ContainerCreate(create) => {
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
            Answer::Container(Box::new(engine.view(&engine.create(spec)?)))
        }
        Op::ContainerList => {
            Answer::Containers(engine.list().iter().map(|c| engine.view(c)).collect())
        }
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
        Op::VolumeCreate { name, labels } => {
            let record =
                engine.volume_create(Some(name), labels, std::collections::BTreeMap::new())?;
            Answer::Volume(Engine::<F>::volume_view(&record, Vec::new()))
        }
        // Sizes are measured when the VM is awake (asking wakes nothing); asleep, the last ones are kept.
        Op::VolumeList => Answer::Volumes(volumes(engine)),
        Op::DiskUsage => {
            engine.refresh_disk();
            Answer::Disk(engine.disk())
        }
        other => {
            return Err(Fault::new(
                ErrorCode::Internal,
                format!("{other:?} is not answered from stored state"),
            ));
        }
    })
}

/// `volume.list`, each with what it holds as last measured (measured now when the VM is awake).
fn volumes<F: Fs>(engine: &Arc<Engine<F>>) -> Vec<doze_containers_proto::control::VolumeView> {
    engine.refresh_disk();
    let sizes = engine.volume_sizes();
    engine
        .volumes()
        .into_iter()
        .map(|(v, users)| {
            let mut view = Engine::<F>::volume_view(&v, users);
            view.bytes = sizes.get(&v.name).copied().unwrap_or(0);
            view
        })
        .collect()
}

fn unary<F: Fs>(engine: &Arc<Engine<F>>, op: Op) -> Result<Answer, Fault> {
    Ok(match op {
        Op::EngineWake => Answer::Engine(engine.wake()?),
        Op::EngineStop { force, exit } => Answer::Engine(engine.engine_stop(force, exit)?),
        Op::EngineWarm { secs } => Answer::Engine(engine.set_warm(secs)?),
        Op::DiskReclaim { dry_run, volumes } => {
            engine.refresh_disk();
            Answer::Reclaimed(engine.reclaim_disk(dry_run, volumes)?)
        }
        Op::ImageRemove { image } => engine.remove_image(&image, false).map(|_| done())?,
        Op::ContainerStart { container } => {
            let id = engine.resolve(&container)?;
            if engine.inspect(&id)?.asleep {
                engine.rouse(&id, crate::engine::Trigger::Start)?;
                return Ok(Answer::Container(Box::new(
                    engine.view(&engine.inspect(&id)?),
                )));
            }
            Answer::Container(Box::new(engine.view(&engine.start(&id)?)))
        }
        Op::ContainerStop {
            container,
            grace_secs,
        } => {
            let by = crate::asker::client();
            Answer::Container(Box::new(
                engine.view(&engine.stop_by(&container, grace_secs, by)?),
            ))
        }
        Op::ContainerSleep { container } => {
            Answer::Container(Box::new(engine.view(&engine.sleep_now(&container)?)))
        }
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
    cancelled: &AtomicBool,
) {
    let every = Duration::from_millis(u64::from(interval_ms.unwrap_or(1000).max(250)));
    out.frame(id, FrameBody::Ok(done()));
    let mut before: HashMap<String, (u64, std::time::Instant)> = HashMap::new();
    let mut seq = 0;
    'stream: while !cancelled.load(Ordering::Relaxed) {
        // The wait, looked at often enough that a cancel ends the stream within 100 ms.
        let until = std::time::Instant::now() + every;
        while let Some(left) = until.checked_duration_since(std::time::Instant::now()) {
            if cancelled.load(Ordering::Relaxed) {
                break 'stream;
            }
            std::thread::sleep(left.min(Duration::from_millis(100)));
        }
        let Some(mut all) = engine.stats_all() else {
            before.clear();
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
            kind: EventKind::Stats(StatsView { containers }),
        };
        if !out.frame(id, FrameBody::Event(event)) {
            return;
        }
    }
    out.frame(id, FrameBody::End {});
}

/// Ops that may take time or are streams: on a thread of their own.
pub(super) fn slow<F: Fs>(
    engine: &Arc<Engine<F>>,
    out: &Out,
    id: u64,
    op: Op,
    cancelled: &AtomicBool,
) {
    match op {
        Op::Events { since } => {
            let (past, live) = engine.subscribe(since);
            out.frame(id, FrameBody::Ok(done()));
            for event in past.iter().filter_map(|h| event_of(engine, h)) {
                out.frame(id, FrameBody::Event(event));
            }
            while !cancelled.load(Ordering::Relaxed) {
                match live.recv_timeout(Duration::from_millis(200)) {
                    Ok(happening) => {
                        let sent = event_of(engine, &happening)
                            .is_none_or(|event| out.frame(id, FrameBody::Event(event)));
                        if !sent {
                            break;
                        }
                    }
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
            out.frame(id, FrameBody::End {});
        }
        Op::ImagePull {
            reference,
            platform,
        } => {
            out.frame(id, FrameBody::Ok(done()));
            let mut seq = 0;
            let pulled = engine.pull(&reference, platform, &mut |step| {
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
        other => {
            let body = match unary(engine, other) {
                Ok(answer) => FrameBody::Ok(answer),
                Err(fault) => FrameBody::Err(fault),
            };
            out.frame(id, body);
        }
    }
}
