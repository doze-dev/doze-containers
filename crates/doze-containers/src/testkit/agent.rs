//! The fake agent: the guest protocol's operations answered from the [`World`]'s maps.

use std::io::Write;
use std::os::unix::net::UnixStream;
use std::sync::Arc;
use std::time::Duration;

use doze_containers_proto::guest::{
    Answer, Capabilities, ContainerState, Listing, Op, ProcessListing, VolumeListing,
};
use doze_containers_proto::{ErrorCode, Fault, StreamTicket};

use super::{State, World};

mod browse;
use crate::agent::{Agent, Duplex};

pub(super) struct FakeAgent(pub(super) Arc<World>);
fn done() -> Result<Answer, Fault> {
    Ok(Answer::Done {})
}

/// The refusal of a start or a release while an exec of the container is still ending, as often as the test asks for it.
fn still_ending(state: &mut State, op: &Op) -> Result<(), Fault> {
    let refusals = match op {
        Op::Start { .. } => &mut state.refuses_start,
        Op::Release { .. } => &mut state.refuses_release,
        _ => return Ok(()),
    };
    if *refusals == 0 {
        return Ok(());
    }
    *refusals -= 1;
    let why = "still has processes ending";
    Err(Fault::new(ErrorCode::Conflict, why))
}

impl FakeAgent {
    fn signal(state: &mut State, container: &str, signal: i32) {
        state.signals.push((container.to_owned(), signal));
        let mut ignoring = state.stubborn.iter().chain(&state.deaf);
        let ignores = signal != 9 && ignoring.any(|s| s == container);
        let lasts = state.dying.iter().any(|s| s == container);
        if !ignores && !lasts && matches!(signal, 9 | 15 | 2 | 3) {
            World::end(state, container, 128 + signal, false);
        }
    }
}

impl FakeAgent {
    /// A started exec writes its line and ends, once the engine has opened its stream.
    fn end_exec(&self, stdio: StreamTicket, (code, said): (i32, &'static str)) {
        let world = Arc::clone(&self.0);
        std::thread::spawn(move || {
            super::eventually("the exec's stream is opened", || {
                world.state.lock().unwrap().streams.contains_key(&stdio.0)
            });
            let mut state = world.state.lock().unwrap();
            let mut stream = state.streams[&stdio.0].try_clone().unwrap();
            let mut frame = vec![2, 0, 0, 0];
            frame.extend_from_slice(&u32::try_from(said.len()).unwrap().to_be_bytes());
            frame.extend_from_slice(said.as_bytes());
            let _ = stream.write_all(&frame);
            World::end_one(&mut state, &stdio.0, code);
            state.calls.push("exec-ended".into());
        });
    }

    /// A stream as the stream port gives it: the engine's end of a pair, the world holding the guest's.
    fn open_raw(&self, ticket: &StreamTicket) -> Result<UnixStream, Fault> {
        let (ours, theirs) =
            UnixStream::pair().map_err(|e| Fault::new(ErrorCode::Internal, e.to_string()))?;
        if ticket.0.starts_with("d-") && ticket.0.contains("-u") {
            // A UDP dial: the "server" echoes each framed datagram back with "echo:" before it.
            let mut server = ours;
            std::thread::spawn(move || {
                loop {
                    let mut length = [0u8; 2];
                    if std::io::Read::read_exact(&mut server, &mut length).is_err() {
                        return;
                    }
                    let mut datagram = vec![0u8; usize::from(u16::from_be_bytes(length))];
                    if std::io::Read::read_exact(&mut server, &mut datagram).is_err() {
                        return;
                    }
                    let mut back = b"echo:".to_vec();
                    back.extend_from_slice(&datagram);
                    let mut frame = u16::try_from(back.len()).unwrap().to_be_bytes().to_vec();
                    frame.extend_from_slice(&back);
                    if server.write_all(&frame).is_err() {
                        return;
                    }
                }
            });
            return Ok(theirs);
        }
        if ticket.0.starts_with("d-") && ticket.0.contains("-r") {
            let answer = self.0.state.lock().unwrap().http_answer;
            let mut server = ours;
            std::thread::spawn(move || {
                let mut request = [0u8; 1024];
                let _ = std::io::Read::read(&mut server, &mut request);
                let _ = server.write_all(answer.as_bytes());
            });
            return Ok(theirs);
        }
        if ticket.0.starts_with("d-") {
            // A dialled connection: the "server" in the container answers once and closes.
            let mut server = ours;
            std::thread::spawn(move || {
                let mut request = [0u8; 4];
                let _ = std::io::Read::read(&mut server, &mut request);
                let _ = server.write_all(b"pong");
            });
            return Ok(theirs);
        }
        self.open_kept(ticket, ours).map(|()| theirs)
    }

    /// A stream of what the world holds under its ticket: an archive, an upload, or a process.
    fn open_kept(&self, ticket: &StreamTicket, ours: UnixStream) -> Result<(), Fault> {
        let mut state = self.0.state.lock().unwrap();
        if let Some(archive) = state.archives.remove(&ticket.0) {
            let mut writer = ours;
            std::thread::spawn(move || {
                let _ = writer.write_all(&archive);
            });
            return Ok(());
        }
        if state.unpacks.remove(&ticket.0) {
            // An upload: read to its end, kept, and answered with one line as the agent answers.
            let (mut reader, world) = (ours, Arc::clone(&self.0));
            std::thread::spawn(move || {
                let archive = super::read_to_end(&reader, "an upload and its end");
                world.state.lock().unwrap().unpacked.push(archive);
                let ok = doze_containers_proto::guest::Frame::Ok {
                    id: 0,
                    answer: Answer::Done {},
                };
                let _ = reader.write_all(&doze_containers_proto::wire::encode(&ok).unwrap());
            });
            return Ok(());
        }
        if state.ended.contains(&ticket.0) {
            drop(ours);
            return Ok(());
        }
        state.streams.insert(ticket.0.clone(), ours);
        Ok(())
    }
}

impl Agent for FakeAgent {
    /// As the real link: the request goes on, and its answer is dropped when it comes too late.
    fn call_within(&self, op: Op, patience: std::time::Duration) -> Result<Answer, Fault> {
        let (done, answered) = std::sync::mpsc::channel();
        let agent = Self(Arc::clone(&self.0));
        std::thread::spawn(move || {
            let _ = done.send(agent.call(op));
        });
        answered
            .recv_timeout(patience)
            .unwrap_or_else(|_| Err(crate::agent::unanswered(patience)))
    }

    // WHY: the fake agent answers every request of the guest protocol in one match, read top to bottom.
    #[allow(clippy::too_many_lines)]
    fn call(&self, op: Op) -> Result<Answer, Fault> {
        let mut state = self.0.state.lock().unwrap();
        if World::enforce_deadline(&mut state) || !state.vm_up {
            return Err(Fault::new(
                ErrorCode::Internal,
                "unexpected EOF: the guest powered off",
            ));
        }
        if !state.vm_up {
            return Err(Fault::new(ErrorCode::Internal, "the VM is down"));
        }
        let name = serde_json::to_value(&op).unwrap()["op"]
            .as_str()
            .unwrap()
            .to_owned();
        state.calls.push(name.clone());
        if state.at_call.as_ref().is_some_and(|(at, _)| *at == name) {
            let then = state.at_call.take().map(|(_, then)| then).unwrap();
            drop(state);
            then();
            state = self.0.state.lock().unwrap();
            if !state.vm_up {
                // The VM went away under the request.
                return Err(Fault::new(
                    ErrorCode::Internal,
                    "unexpected EOF: the guest powered off",
                ));
            }
        }
        if state.failing == Some(name.as_str()) {
            return Err(Fault::new(ErrorCode::Host, "made to fail"));
        }
        if name == "start" {
            state.last_start = serde_json::to_value(&op).ok();
        }
        if let Op::Prepare { layers, .. } = &op {
            for layer in layers {
                if let doze_containers_proto::guest::LayerSource::File { path } = layer {
                    state.layers.push(path.clone());
                }
            }
        }
        still_ending(&mut state, &op)?;
        match op {
            Op::Prepare { container, .. } => {
                state
                    .held
                    .entry(container)
                    .or_default()
                    .state
                    .get_or_insert(ContainerState::Prepared);
                done()
            }
            Op::Start {
                container,
                stdio,
                plan,
                ..
            } => {
                state.shares.bind(&container, plan.as_deref())?;
                state.started.push(container.clone());
                let held = state
                    .held
                    .get_mut(&container)
                    .ok_or_else(|| Fault::new(ErrorCode::NotFound, "not prepared"))?;
                held.state = Some(ContainerState::Running);
                held.ticket = Some(stdio.0);
                held.exited = None;
                held.started = Some(std::time::Instant::now());
                if state.ends_racing {
                    let world = Arc::clone(&self.0);
                    static NEXT: std::sync::atomic::AtomicU64 =
                        std::sync::atomic::AtomicU64::new(1);
                    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let after = Duration::from_micros(n.wrapping_mul(7_919) % 300);
                    let container = container.clone();
                    std::thread::spawn(move || {
                        let began = std::time::Instant::now();
                        while began.elapsed() < after {
                            std::hint::spin_loop();
                        }
                        World::end(&mut world.state.lock().unwrap(), &container, 0, false);
                    });
                }
                if state.ends_at_once {
                    World::end(&mut state, &container, 0, false);
                    // The exit is handled before the answer arrives, as it was in the hang seen for real.
                    drop(state);
                    std::thread::sleep(Duration::from_millis(30));
                }
                Ok(Answer::Started { pid: 42 })
            }
            Op::Exec {
                container, stdio, ..
            } => {
                if let Some(code) = state.exec_fails {
                    let why = "exec: \"/bin/sh\": stat /bin/sh: no such file or directory";
                    return Err(Fault::new(ErrorCode::NotFound, why).with_exit_code(code));
                }
                state.execs.insert(stdio.0.clone(), container);
                state.cpu_used.0 += state.exec_cpu_usec;
                let ends = if state.exec_ends.len() > 1 {
                    state.exec_ends.pop_front()
                } else {
                    state.exec_ends.front().copied()
                };
                if let Some(end) = ends {
                    self.end_exec(stdio, end);
                }
                Ok(Answer::Started { pid: 43 })
            }
            Op::SignalProcess { stdio, signal: 9 } => {
                // One that cannot be killed (it waits for a disk) runs on.
                if !state.exec_deaf {
                    World::end_one(&mut state, &stdio.0, 137);
                }
                done()
            }
            Op::Signal {
                container, signal, ..
            } => {
                let is = state.held.get(&container).and_then(|h| h.state);
                if !matches!(is, Some(ContainerState::Running | ContainerState::Paused)) {
                    // As the real agent.
                    return Err(Fault::new(
                        ErrorCode::Conflict,
                        format!("container {container} is not running"),
                    ));
                }
                let unread = state.unread.contains(&container);
                if signal >= 0 && (state.refuses_signals || unread && signal != 9) {
                    // As the real agent's kernel.
                    return Err(Fault::new(ErrorCode::Host, "signal: No such process"));
                }
                if signal >= 0 {
                    Self::signal(&mut state, &container, signal);
                    return done();
                }
                let deaf = state.deaf.contains(&container);
                match state.looks.pop_front().unwrap_or(Some(!deaf)) {
                    Some(true) => done(),
                    Some(false) => Ok(Answer::Processes(vec![super::first_process()])),
                    None => Ok(Answer::Processes(Vec::new())),
                }
            }
            Op::Freeze { container } | Op::Thaw { container } => {
                let frozen = state.calls.last().is_some_and(|c| c == "freeze");
                // As the real agent: a freeze of what is frozen, and a thaw of what is not, is refused.
                let is = state.held.get(&container).and_then(|h| h.state);
                if is.is_some_and(|is| (is == ContainerState::Paused) == frozen) {
                    let state = if frozen {
                        "already paused"
                    } else {
                        "not paused"
                    };
                    return Err(Fault::new(
                        ErrorCode::Unchanged,
                        format!("container {container} is {state}"),
                    ));
                }
                if let Some(held) = state.held.get_mut(&container) {
                    held.state = Some(if frozen {
                        ContainerState::Paused
                    } else {
                        ContainerState::Running
                    });
                }
                done()
            }
            Op::Release { container, volumes } => {
                state.held.remove(&container);
                state.released.push((container, volumes));
                done()
            }
            Op::List => Ok(Answer::Listed(
                state
                    .held
                    .iter()
                    .map(|(id, h)| Listing {
                        container: id.clone(),
                        state: h.state.unwrap_or(ContainerState::Prepared),
                        exited: h.exited,
                        processes: h
                            .ticket
                            .iter()
                            .map(|t| ProcessListing {
                                stdio: StreamTicket(t.clone()),
                                pid: 42,
                                first: true,
                                buffered_bytes: 0,
                                dropped_bytes: 0,
                            })
                            .collect(),
                    })
                    .collect(),
            )),
            Op::VolumeCreate { name, .. } => {
                state.volumes.push(name);
                done()
            }
            Op::VolumeList { sizes } => Ok(Answer::Volumes {
                volumes: state
                    .volumes
                    .iter()
                    .map(|name| VolumeListing {
                        name: name.clone(),
                        used_by: state.mounted.get(name).cloned().into_iter().collect(),
                        bytes: state.volume_bytes.get(name).copied().filter(|_| sizes),
                        complete: true,
                        anonymous: false,
                    })
                    .collect(),
                disk_bytes: 1 << 30,
                disk_free_bytes: 1 << 29,
            }),
            Op::VolumeRemove { name } => {
                state.volumes.retain(|v| *v != name);
                done()
            }
            Op::Uplink => Ok(Answer::Uplink(doze_containers_proto::guest::UplinkInfo {
                interface: "eth0".into(),
                address: "192.168.64.2/24".parse().ok(),
                router: "192.168.64.1".parse().ok(),
                resolvers: vec!["192.168.64.1".parse().unwrap()],
                ..Default::default()
            })),
            Op::NetworkCreate(spec) => {
                state.networks.push(spec.name);
                done()
            }
            Op::NetworkRemove { name } => {
                state.networks.retain(|n| *n != name);
                done()
            }
            Op::Dial {
                container,
                port,
                stdio,
                wait_ms,
                ..
            } => {
                let up = state
                    .held
                    .get(&container)
                    .is_some_and(|h| h.ticket.is_some());
                let dial = super::dials::Waits::new(&container, port, wait_ms);
                if !up || wait_ms == 0 && !dial.listens(&state) {
                    return Err(Fault::new(ErrorCode::Host, "connection refused"));
                }
                // As the real agent: it answers at once, and the stream opened under the ticket waits.
                state.dials.insert(stdio.0, dial);
                done()
            }
            // Each running container: 7 MiB, a millisecond of CPU more at each asking, and 1500 bytes in and 900
            // out.
            Op::Stats => {
                state.stats_asked += 1;
                let asked = state.stats_asked;
                let since = state.cpu_used.1.replace(std::time::Instant::now());
                if let Some(since) = since.filter(|_| state.cpu_busy) {
                    let busy = since.elapsed().as_micros();
                    state.cpu_used.0 += u64::try_from(busy).unwrap_or(0);
                }
                let each = if state.cpu_idle { 0 } else { asked * 1000 };
                let cpu_usec = each + state.cpu_used.0;
                Ok(Answer::Stats(
                    state
                        .held
                        .iter()
                        .filter(|(_, h)| matches!(h.state, Some(ContainerState::Running)))
                        .map(|(id, _)| doze_containers_proto::guest::ContainerStats {
                            container: id.clone(),
                            memory_bytes: 7 << 20,
                            cpu_usec,
                            pids: 1,
                            rx_bytes: Some(asked * 1500),
                            tx_bytes: Some(asked * 900),
                            read_bytes: state.written.map(|_| 4096),
                            written_bytes: state.written,
                        })
                        .collect(),
                ))
            }
            Op::Changes { .. } => Ok(Answer::Changes(
                state
                    .writable
                    .iter()
                    .map(|(path, kind, _)| doze_containers_proto::guest::Change {
                        path: path.clone(),
                        kind: *kind,
                    })
                    .collect(),
            )),
            Op::ArchiveGet { path, stdio, .. } => {
                let (stat, archive) = World::archive_of(&state, &path)?;
                state.archives.insert(stdio.0, archive);
                Ok(Answer::Path(stat))
            }
            Op::ListDir(ask) => Ok(Answer::Files(browse::listing_of(&state, &ask.path))),
            Op::ReadFile(ask) => browse::chunk_of(&state, &ask),
            Op::ArchiveStat { path, .. } => Ok(Answer::Path(World::archive_of(&state, &path)?.0)),
            Op::ArchivePut { stdio, .. } => {
                state.unpacks.insert(stdio.0);
                done()
            }
            Op::Firewall { policy } => {
                state.firewall = Some(policy);
                let takes = state.firewall_ms;
                drop(state);
                std::thread::sleep(Duration::from_millis(takes));
                done()
            }
            Op::ShareAdd(spec) => state.shares.add(spec),
            Op::ShareRemove { host_path } => {
                let running = World::running_in(&state);
                state.shares.remove(&host_path, &running)
            }
            Op::ShareList => Ok(state.shares.list()),
            Op::Listening { container } => Ok(Answer::Listening(World::heard(&state, &container))),
            Op::Listeners { container } => {
                Ok(Answer::Listeners(doze_containers_proto::guest::Listeners {
                    open: World::heard(&state, &container),
                    loopback: state.loopback.clone().unwrap_or_default(),
                }))
            }
            _ => done(),
        }
    }

    fn open_stream(&self, ticket: &StreamTicket) -> Result<Box<dyn Duplex>, Fault> {
        // A session whose agent's side the test speaks itself, in frames.
        if let Some(made) = self.0.state.lock().unwrap().waiting.remove(&ticket.0) {
            return Ok(Box::new(crate::framed::Framed::over(
                Arc::new(made),
                None,
                None,
            )));
        }
        self.waited(ticket, &|| false)?;
        let raw = self.open_raw(ticket)?;
        if !self.0.state.lock().unwrap().framed {
            return Ok(Box::new(doze_session::unix::Waited(raw)));
        }
        const WINDOWS: Option<doze_session::Windows> = Some(doze_session::Windows::ASKED);
        let fail = |e: std::io::Error| Fault::new(ErrorCode::Internal, e.to_string());
        let (engine_end, wire) = UnixStream::pair().map_err(fail)?;
        let world = Arc::clone(&self.0);
        std::thread::spawn(move || {
            let _ = doze_guest::session::relay(&wire, &[], WINDOWS, &raw);
            world.state.lock().unwrap().wires.push(wire);
        });
        Ok(Box::new(crate::framed::Framed::over(
            Arc::new(engine_end),
            None,
            WINDOWS,
        )))
    }

    fn open_held(
        &self,
        ticket: &StreamTicket,
        held: &dyn Fn(crate::agent::Stop),
    ) -> Result<Box<dyn Duplex>, Fault> {
        let ended = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop = Arc::clone(&ended);
        held(Box::new(move || {
            stop.store(true, std::sync::atomic::Ordering::Relaxed);
        }));
        self.waited(ticket, &|| ended.load(std::sync::atomic::Ordering::Relaxed))?;
        self.open_stream(ticket)
    }

    fn dial_port(
        &self,
        container: &str,
        port: u16,
        first: &[u8],
        wait_ms: u64,
    ) -> Option<crate::agent::PortSession> {
        self.session(container, port, first, wait_ms)
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            kernel: "fake".into(),
            features: {
                let state = self.0.state.lock().unwrap();
                let mut features = Vec::new();
                if state.listening.is_some() {
                    features.push(doze_containers_proto::guest::LISTENING_FEATURE.to_owned());
                }
                if state.loopback.is_some() {
                    features.push(doze_containers_proto::guest::LISTENERS_FEATURE.to_owned());
                }
                features
            },
            architectures: vec!["arm64".into()],
            cpus: 2,
            memory_bytes: 1 << 30,
        }
    }

    fn close(&self) {
        self.0.state.lock().unwrap().events = None;
    }
}
