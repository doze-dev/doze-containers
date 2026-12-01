//! The agent on a Linux host: a child of the engine, told by flags where its sockets and its state are.

use std::ffi::CString;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::{Arc, PoisonError};

use crate::ids::Layout;
use crate::linux::channel::Channel;
use crate::linux::conn::Listener;
use crate::linux::serve::{Setup, own_exe, serve};

fn usage() -> ExitCode {
    eprintln!(
        "doze-guest: `--listen DIR` (control.sock and streams.sock in DIR) or `--stdio --streams SOCKET`, with --state DIR, --cgroup DIR, --data DIR and --exe PATH"
    );
    ExitCode::from(64)
}

/// A child of the engine on a Linux host: the protocol on Unix sockets, or on standard input and output.
pub(crate) fn hosted(args: &[String]) -> ExitCode {
    let mut layout = Layout {
        state: "/run/doze-guest".into(),
        cgroups: "/sys/fs/cgroup/doze".into(),
        data: None,
    };
    let mut data = Ok(None);
    let uplink = crate::linux::uplink::Shared::default();
    let (mut exe, mut stdio, mut listen, mut streams) = (own_exe(), false, None, None);
    let mut rest = args.iter();
    while let Some(flag) = rest.next() {
        if flag == "--stdio" {
            stdio = true;
            continue;
        }
        match (flag.as_str(), rest.next()) {
            ("--listen", Some(dir)) => listen = Some(PathBuf::from(dir)),
            ("--streams", Some(path)) => streams = Some(PathBuf::from(path)),
            ("--state", Some(dir)) => layout.state = dir.into(),
            ("--cgroup", Some(dir)) => layout.cgroups = dir.into(),
            // A directory that stands for the data disk: on a Linux host the engine gives the agent one.
            ("--data", Some(dir)) => {
                data = crate::linux::datadisk::open(std::path::Path::new(dir)).map(Some)
            }
            ("--exe", Some(path)) => exe = CString::new(path.as_str()).unwrap_or(exe),
            // The interface that leads out of this network namespace: what traffic leaving for the outside
            // is masqueraded on. (In the VM the agent finds it itself and asks DHCP for its address.)
            ("--uplink", Some(name)) => {
                uplink
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .interface
                    .clone_from(name);
            }
            _ => return usage(),
        }
    }
    let streams = streams.or_else(|| listen.as_ref().map(|dir| dir.join("streams.sock")));
    let control = match (&listen, stdio) {
        (Some(dir), false) => Listener::unix(&dir.join("control.sock")),
        (None, true) => Ok(Listener::Stdio(false)),
        _ => return usage(),
    };
    let (Ok(control), Some(Ok(streams))) = (control, streams.map(|path| Listener::unix(&path)))
    else {
        eprintln!("doze-guest: cannot listen on the sockets asked for");
        return ExitCode::from(74);
    };
    // Orphans of the containers fall to this process, as they would to process 1.
    let _ = rustix::process::set_child_subreaper(rustix::process::getpid().into());
    let setup = Setup {
        layout,
        exe,
        block_layers: false,
        control,
        streams,
        dial: None,
        data,
        uplink,
    };
    let channel = Arc::new(Channel::default());
    crate::linux::diskwatch::start(&setup.data, &channel);
    crate::linux::trim::start(&setup.data);
    serve(setup, &channel);
    ExitCode::SUCCESS
}
