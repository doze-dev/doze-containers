//! What the fake runtime does with a request about a container's processes, limits or files.

use doze_containers_proto::Fault;
use doze_containers_proto::files::{DirListing, FileChunk};
use doze_containers_proto::guest::{Answer, PathStat, ProcessInfo};

use crate::agent_tests::Fake;
use crate::runtime::OpsCall;

fn process(pid: u32, ppid: u32) -> ProcessInfo {
    ProcessInfo {
        pid,
        container_pid: pid % 100,
        ppid,
        uid: 0,
        gid: 0,
        state: "S".into(),
        tty: None,
        cpu_usec: 0,
        start_unix_secs: 0,
        command: vec!["x".into()],
        stdio: None,
    }
}

/// What the fake runtime does with a request about a container: it records it, checks that the agent only
/// asks what its rules allow, and answers something of the right kind.
pub(in crate::agent_tests) fn fake(fake: &mut Fake, call: &OpsCall<'_>) -> Result<Answer, Fault> {
    let alive = |fake: &Fake, container: &str| fake.running.values().any(|c| c == container);
    match call {
        OpsCall::Listening { pid } => {
            fake.call("ops_listening", pid.to_string())?;
            Ok(Answer::Listening(vec![80, 5432]))
        }
        OpsCall::Listeners { pid } => {
            fake.call("ops_listeners", pid.to_string())?;
            Ok(Answer::Listeners(doze_containers_proto::guest::Listeners {
                open: vec![80],
                loopback: vec![5173],
            }))
        }
        OpsCall::Top { container } => {
            fake.call("ops_top", (*container).to_owned())?;
            assert!(
                alive(fake, container),
                "top of a container that is not running"
            );
            // Every process the agent started, a program under each (as an exec's is under its helper),
            // and a child of that program.
            let mut all = Vec::new();
            for pid in fake
                .running
                .iter()
                .filter(|(_, c)| c == container)
                .map(|(pid, _)| *pid)
            {
                all.extend([
                    process(pid, 1),
                    process(pid + 1000, pid),
                    process(pid + 2000, pid + 1000),
                ]);
            }
            Ok(Answer::Processes(all))
        }
        OpsCall::SignalOne {
            container,
            pid,
            first,
            signal,
        } => {
            let known = fake.running.get(pid).map(String::as_str);
            assert_eq!(
                known,
                Some(*container),
                "a signal to a process that is gone"
            );
            fake.call("ops_signal", format!("{container} {pid} {first} {signal}"))?;
            Ok(Answer::Done {})
        }
        OpsCall::Update { container, files } => {
            assert!(
                alive(fake, container),
                "update of a container that is not running"
            );
            assert!(crate::limits::check(files).is_ok(), "an unchecked plan");
            fake.call("ops_update", format!("{container} {}", files.len()))?;
            Ok(Answer::Updated(
                files.iter().map(|(file, _)| file.clone()).collect(),
            ))
        }
        files => fake_files(fake, files),
    }
}

/// The part of [`fake`] that is about files.
fn fake_files(fake: &mut Fake, call: &OpsCall<'_>) -> Result<Answer, Fault> {
    let pid_of = |fake: &Fake, container: &str, pid: Option<u32>| {
        if let Some(pid) = pid {
            let known = fake.running.get(&pid).map(String::as_str);
            assert_eq!(known, Some(container), "a first process that is not one");
        }
        assert!(fake.prepared.contains(container), "files of no container");
        pid.map_or_else(|| "stopped".to_owned(), |pid| pid.to_string())
    };
    let stat = || PathStat {
        name: "x".into(),
        size: 1,
        mode: 0o100_644,
        mtime_secs: 0,
        mtime_nanos: 0,
        link_target: String::new(),
    };
    match call {
        OpsCall::Stat {
            container,
            pid,
            path,
        } => {
            let pid = pid_of(fake, container, *pid);
            fake.call("ops_stat", format!("{container} {pid} {path}"))?;
            Ok(Answer::Path(stat()))
        }
        OpsCall::Get {
            container,
            pid,
            path,
            stdio,
        } => {
            let pid = pid_of(fake, container, *pid);
            fake.call("ops_get", format!("{container} {pid} {path} {}", stdio.0))?;
            Ok(Answer::Path(stat()))
        }
        OpsCall::Put {
            container,
            pid,
            path,
            stdio,
            no_overwrite,
            chown,
        } => {
            let pid = pid_of(fake, container, *pid);
            let detail = format!(
                "{container} {pid} {path} {} {no_overwrite} {chown:?}",
                stdio.0
            );
            fake.call("ops_put", detail)?;
            Ok(Answer::Done {})
        }
        OpsCall::Export { container, stdio } => {
            pid_of(fake, container, None);
            fake.call("ops_export", format!("{container} {}", stdio.0))?;
            Ok(Answer::Done {})
        }
        OpsCall::Changes { container, stdio } => {
            pid_of(fake, container, None);
            let stream = stdio.map(|ticket| ticket.0.as_str()).unwrap_or_default();
            fake.call("ops_changes", format!("{container} {stream}"))?;
            Ok(match stdio {
                Some(_) => Answer::Done {},
                None => Answer::Changes(Vec::new()),
            })
        }
        OpsCall::List { .. } | OpsCall::Read { .. } => fake_browse(fake, call),
        _ => unreachable!("not a request about files"),
    }
}

/// The part of [`fake`] that is about browsing files.
fn fake_browse(fake: &mut Fake, call: &OpsCall<'_>) -> Result<Answer, Fault> {
    let pid_of = |fake: &Fake, container: &str, pid: Option<u32>| {
        assert!(fake.prepared.contains(container), "files of no container");
        pid.map_or_else(|| "stopped".to_owned(), |pid| pid.to_string())
    };
    match call {
        OpsCall::List { pid, ask } => {
            let pid = pid_of(fake, &ask.container, *pid);
            fake.call("ops_list", format!("{} {pid} {}", ask.container, ask.path))?;
            Ok(Answer::Files(DirListing {
                path: ask.path.clone(),
                entries: Vec::new(),
                total: 0,
            }))
        }
        OpsCall::Read { pid, ask } => {
            let pid = pid_of(fake, &ask.container, *pid);
            let detail = format!(
                "{} {pid} {} {} {}",
                ask.container, ask.path, ask.offset, ask.length
            );
            fake.call("ops_read", detail)?;
            Ok(Answer::Chunk(FileChunk {
                path: ask.path.clone(),
                size: 0,
                mtime_secs: 0,
                mtime_nanos: 0,
                offset: ask.offset,
                bytes: Vec::new(),
            }))
        }
        _ => unreachable!("not a request about browsing"),
    }
}
