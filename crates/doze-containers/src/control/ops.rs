//! Each op of the control protocol, mapped onto the engine.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use doze_containers_proto::control::{Answer, FrameBody, Op, PullProgress};
use doze_containers_proto::{ErrorCode, Fault};
use doze_fs::fs::Fs;

use super::{Out, done, event_of};
use crate::engine::{CreateSpec, Engine, PullEvent, Ticket};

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
        } => {
            let container = engine.resolve(&container)?;
            Answer::Stream(engine.issue(Ticket::Logs {
                container,
                follow,
                tail,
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
        Op::VolumeList => Answer::Volumes(
            engine
                .volumes()
                .into_iter()
                .map(|(v, users)| Engine::<F>::volume_view(&v, users))
                .collect(),
        ),
        Op::DiskUsage => Answer::Disk(engine.disk()),
        other => {
            return Err(Fault::new(
                ErrorCode::Internal,
                format!("{other:?} is not answered from stored state"),
            ));
        }
    })
}

fn unary<F: Fs>(engine: &Arc<Engine<F>>, op: Op) -> Result<Answer, Fault> {
    Ok(match op {
        Op::EngineWake => Answer::Engine(engine.wake()?),
        Op::EngineStop => Answer::Engine(engine.stop_engine()?),
        Op::ImageRemove { image } => engine.remove_image(&image, false).map(|_| done())?,
        Op::ContainerStart { container } => {
            let id = engine.resolve(&container)?;
            if engine.inspect(&id)?.asleep {
                engine.rouse(&id)?;
                return Ok(Answer::Container(Box::new(
                    engine.view(&engine.inspect(&id)?),
                )));
            }
            Answer::Container(Box::new(engine.view(&engine.start(&id)?)))
        }
        Op::ContainerStop {
            container,
            grace_secs,
        } => Answer::Container(Box::new(engine.view(&engine.stop(&container, grace_secs)?))),
        Op::ContainerSignal { container, signal } => {
            engine.kill(&container, &signal).map(|()| done())?
        }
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
        other => {
            return Err(Fault::new(
                ErrorCode::Internal,
                format!("{other:?} has no handler"),
            ));
        }
    })
}

fn progress_of(event: PullEvent) -> PullProgress {
    match event {
        PullEvent::Resolved { layers, bytes } => PullProgress::Resolved {
            layers: u32::try_from(layers).unwrap_or(u32::MAX),
            bytes,
        },
        PullEvent::Layer {
            digest,
            state,
            bytes,
        } => PullProgress::Layer {
            digest,
            state: state.to_owned(),
            done_bytes: bytes,
        },
    }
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
                    kind: doze_containers_proto::control::EventKind::Pull(progress_of(step)),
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
