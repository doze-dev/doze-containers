//! Bind sources that are missing, links, or outside what is shared; the engine's socket; shares added to and
//! taken from a running VM; who owns what.

use std::io::{Read, Write};
use std::os::unix::fs::{MetadataExt, symlink};

use doze_containers_proto::ErrorCode;
use doze_containers_proto::guest::{Answer, Op, ShareSpec};
use doze_runspec::{ContainerRequest, Mount};

use super::{Rig, TAG, bind};
use crate::scenarios::Tally;
use crate::shell;

/// Starts a container with these mounts and gives the agent's refusal.
fn refused(rig: &mut Rig, name: &str, mounts: Vec<Mount>) -> Option<doze_containers_proto::Fault> {
    let request = ContainerRequest {
        mounts,
        ..shell("true")
    };
    rig.vm.prepare(name, &rig.tools);
    let spec = rig.vm.spec(name, &rig.tools, &request);
    let fault = match rig.vm.start(name, spec) {
        Ok(stdio) => {
            let _ = rig.vm.client.wait_exit(&stdio);
            None
        }
        Err(fault) => Some(fault),
    };
    rig.vm.release(name);
    fault
}

pub(crate) fn sources(rig: &mut Rig, t: &mut Tally) {
    println!("sources: missing, links, outside");
    let tree = rig.fresh("sources");
    let tree_text = tree.to_string_lossy().into_owned();
    std::fs::create_dir_all(tree.join("real/inner")).unwrap();
    std::fs::write(tree.join("real/inner/f"), "found\n").unwrap();
    symlink("real/inner", tree.join("stays")).unwrap();
    symlink("/etc", tree.join("absolute")).unwrap();
    symlink("../../../../../../../../etc", tree.join("climbs")).unwrap();
    symlink("/etc/passwd", tree.join("real/passwd-link")).unwrap();

    rig.host.share(&mut rig.vm, &tree, false);
    // Missing: `-v` makes it on the Mac (the engine does: only the host can), `--mount` refuses.
    let missing = tree.join("made/by/the/engine");
    let source = rig.host.source(&mut rig.vm, &missing, true).unwrap();
    let (exit, out, _) = rig.sh(
        "ls -a /m | wc -l; touch /m/x",
        vec![bind(&source, "/m", false)],
    );
    t.check(
        "a missing source with -v: the engine makes the directory on the Mac, owned by the user",
        exit.code == 0
            && out == "2\n"
            && missing.join("x").exists()
            && missing.metadata().unwrap().uid() == rig.dir.metadata().unwrap().uid(),
        (&out, missing.exists()),
    );
    let never = tree.join("never-made");
    let said = rig.host.source(&mut rig.vm, &never, false).unwrap_err();
    t.check(
        "a missing source with --mount: the engine refuses in Docker's words, and makes nothing",
        said.contains("bind source path does not exist") && !never.exists(),
        &said,
    );
    // If the engine passes a missing path on anyway, the agent says the same and makes nothing.
    let fault = refused(
        rig,
        "b-missing",
        vec![bind(&format!("{tree_text}/never-made"), "/m", false)],
    );
    t.check(
        "the agent refuses a source that is not there, by name, with 125",
        fault.as_ref().is_some_and(|f| {
            f.message.contains("bind source path does not exist")
                && f.message.contains("never-made")
                && f.exit_code == Some(125)
        }) && !never.exists(),
        &fault,
    );

    // A link as the source: the engine resolves it on the Mac.
    let source = rig
        .host
        .source(&mut rig.vm, &tree.join("stays"), false)
        .unwrap();
    let (_, out, _) = rig.sh("cat /m/f", vec![bind(&source, "/m", true)]);
    t.check(
        "a source that is a link inside the share: resolved on the Mac, bound",
        source.ends_with("/real/inner") && out == "found\n",
        (&source, &out),
    );
    let said = rig
        .host
        .source(&mut rig.vm, &tree.join("absolute"), false)
        .unwrap_err();
    t.check(
        "a source that is a link to /etc: the engine resolves it and refuses what may not be shared",
        said.contains("/private/etc") && said.contains("outside"),
        &said,
    );
    // The same paths given to the agent unresolved (an engine that did not look, or a link swapped after
    // it looked): the agent opens the source beneath the share and follows no link out of it.
    let fault = refused(
        rig,
        "b-abs",
        vec![bind(&format!("{tree_text}/absolute/hosts"), "/m", true)],
    );
    t.check(
        "the agent refuses a source that leaves the share through an absolute link",
        fault
            .as_ref()
            .is_some_and(|f| f.message.contains("leads out of the shared directory")),
        &fault,
    );
    let fault = refused(
        rig,
        "b-climb",
        vec![bind(&format!("{tree_text}/climbs"), "/m", true)],
    );
    t.check(
        "and one that climbs out with ..",
        fault
            .as_ref()
            .is_some_and(|f| f.message.contains("leads out of the shared directory")),
        &fault,
    );
    let (_, out, _) = rig.sh(
        "cat /m/f",
        vec![bind(&format!("{tree_text}/stays"), "/m", true)],
    );
    t.check(
        "a link that stays inside the share is followed by the agent too",
        out == "found\n",
        &out,
    );
    // A link INSIDE a bound tree is the container's to follow, in its own root.
    let (_, out, _) = rig.sh(
        "readlink /m/passwd-link; head -1 /m/passwd-link",
        vec![bind(&format!("{tree_text}/real"), "/m", true)],
    );
    t.check(
        "a link inside the bound tree resolves in the container's root, not on the Mac",
        out == "/etc/passwd\nroot:x:0:0:root:/root:/bin/sh\n",
        &out,
    );

    // Outside every share.
    for path in [
        "/etc",
        "/proc",
        "/data/volumes",
        "/",
        "/Users",
        "/run/doze/shares",
    ] {
        let fault = refused(rig, "b-outside", vec![bind(path, "/m", true)]);
        let named = fault.as_ref().is_some_and(|f| {
            f.code == ErrorCode::Invalid
                && f.message.contains(&format!(
                    "bind source path {path} is not in a directory the host shares"
                ))
                && f.exit_code == Some(125)
        });
        t.check(
            &format!("a source outside every share is refused by name: {path}"),
            named,
            &fault,
        );
    }

    // A share the host made read-only.
    let sealed = rig.fresh("sealed");
    std::fs::write(sealed.join("f"), "sealed\n").unwrap();
    rig.host.share(&mut rig.vm, &sealed, true);
    let sealed_text = sealed.to_string_lossy().into_owned();
    let fault = refused(rig, "b-sealed", vec![bind(&sealed_text, "/m", false)]);
    t.check(
        "a read-write bind from a share the host made read-only is refused by name",
        fault
            .as_ref()
            .is_some_and(|f| f.message.contains("shares read-only")),
        &fault,
    );
    // Even a privileged container that remounts the bind writable cannot write: the Mac refuses.
    let request = ContainerRequest {
        mounts: vec![bind(&sealed_text, "/m", true)],
        privileged: true,
        ..shell(
            "cat /m/f; mount -o remount,rw,bind /m && echo remounted; echo x > /m/new; rm /m/f; true",
        )
    };
    let (_, out, err) = rig.run(&request);
    t.check(
        "a read-only share holds against a privileged container: the Mac itself refuses the write",
        out == "sealed\nremounted\n"
            && err.matches("not permitted").count() == 2
            && !sealed.join("new").exists()
            && sealed.join("f").exists(),
        (&out, &err),
    );
}

pub(crate) fn engine_socket(rig: &mut Rig, t: &mut Tally) {
    println!("the engine's socket");
    let paths = vec![
        "/var/run/docker.sock".to_owned(),
        "/Users/me/.doze/docker.sock".to_owned(),
    ];
    rig.vm.call(Op::EngineSockets { paths }).unwrap();
    // No share holds /var/run: the bind is the engine's socket and nothing of the Mac's file system.
    let script = r#"
import os, socket, stat
print(stat.filemode(os.stat("/var/run/docker.sock").st_mode), os.stat("/var/run/docker.sock").st_uid)
for path in ["/var/run/docker.sock", "/custom.sock"]:
    s = socket.socket(socket.AF_UNIX); s.connect(path)
    s.sendall(b"GET /_ping HTTP/1.0\r\n\r\n"); s.shutdown(socket.SHUT_WR)
    answer = b""
    while True:
        part = s.recv(4096)
        if not part: break
        answer += part
    print(path, answer.decode().split("\r\n")[0], len(answer))
"#;
    let request = ContainerRequest {
        mounts: vec![
            bind("/var/run/docker.sock", "/var/run/docker.sock", false),
            bind("/Users/me/.doze/docker.sock", "/custom.sock", false),
        ],
        entrypoint: Some(vec![String::new()]),
        command: Some(vec!["python3".into(), "-c".into(), script.to_owned()]),
        ..ContainerRequest::default()
    };
    rig.vm.prepare("ryuk", &rig.tools);
    let spec = rig.vm.spec("ryuk", &rig.tools, &request);
    let stdio = rig.vm.start("ryuk", spec).unwrap();
    let mut seen = Vec::new();
    for _ in 0..2 {
        // The engine's half: hear of the connection, come for it, and be an API server on it.
        let (socket, ticket, container) = rig.vm.client.socket_connection().unwrap();
        let mut conn = rig.vm.client.claim(&ticket).unwrap();
        let mut request = String::new();
        conn.read_to_string(&mut request).unwrap();
        let body = vec![b'k'; 200_000];
        conn.write_all(b"HTTP/1.0 200 OK\r\n\r\n").unwrap();
        conn.write_all(&body).unwrap();
        drop(conn);
        seen.push((socket, ticket.0, container, request));
    }
    let exit = rig.vm.wait_progressing("ryuk", &stdio).unwrap();
    let out = rig.vm.client.stdout(&stdio);
    rig.vm.release("ryuk");
    t.check(
        "a bind of the engine's socket is a socket in the container (root's, mode 660)",
        out.starts_with("srw-rw---- 0\n"),
        &out,
    );
    t.check(
        "each connection is announced with the socket's host path, a ticket and the container",
        seen.len() == 2
            && seen.iter().map(|s| s.0.as_str()).collect::<Vec<_>>()
                == ["/var/run/docker.sock", "/Users/me/.doze/docker.sock"]
            && seen
                .iter()
                .all(|s| s.1.starts_with("engine-socket.") && s.2.as_deref() == Some("ryuk")),
        &seen,
    );
    t.check(
        "the stream is the connection: the request arrives with its end, 200 kB of answer goes back",
        exit.code == 0
            && seen.iter().all(|s| s.3 == "GET /_ping HTTP/1.0\r\n\r\n")
            && out.contains("/var/run/docker.sock HTTP/1.0 200 OK 200019")
            && out.contains("/custom.sock HTTP/1.0 200 OK 200019"),
        (&out, rig.vm.client.stderr(&stdio)),
    );
    let fault = rig
        .vm
        .client
        .claim(&doze_containers_proto::StreamTicket(
            "engine-socket.999".into(),
        ))
        .unwrap_err();
    t.check(
        "a ticket nothing waits under is not-found",
        fault.code == ErrorCode::NotFound,
        &fault,
    );
}

pub(crate) fn shares_come_and_go(rig: &mut Rig, t: &mut Tally) {
    println!("shares added to and taken from the running VM");
    let busy = rig.fresh("busy");
    for n in 0..2000 {
        std::fs::write(busy.join(format!("f{n}")), format!("content {n}\n")).unwrap();
    }
    let mount = rig.bound(&busy, "/busy", false);
    let request = ContainerRequest {
        mounts: vec![mount],
        ..shell(
            "n=0; while [ $n -lt 40 ]; do cat /busy/f* | md5sum; echo $n > /busy/progress; n=$((n+1)); done | sort | uniq -c",
        )
    };
    rig.vm.prepare("b-busy", &rig.tools);
    let spec = rig.vm.spec("b-busy", &rig.tools, &request);
    let stdio = rig.vm.start("b-busy", spec).unwrap();
    // While it reads: other directories are shared and unshared, 30 times.
    let mut cycles = 0;
    for n in 0..30 {
        let extra = rig.fresh(&format!("extra{n}"));
        std::fs::write(extra.join("here"), "here\n").unwrap();
        rig.host.share(&mut rig.vm, &extra, n % 2 == 0);
        if rig.host.unshare(&mut rig.vm, &extra).is_ok() {
            cycles += 1;
        }
    }
    let listed = rig.vm.call(Op::ShareList).unwrap();
    let in_use = rig.host.unshare(&mut rig.vm, &busy);
    let exit = rig.vm.wait_progressing("b-busy", &stdio).unwrap();
    let out = rig.vm.client.stdout(&stdio);
    t.check(
        "30 shares added and removed while a container reads 2,000 files 40 times: every pass the same",
        exit.code == 0 && cycles == 30 && out.trim_start().starts_with("40 "),
        (&out, rig.vm.client.stderr(&stdio)),
    );
    let Answer::Shares(shares) = listed else {
        panic!("{listed:?}")
    };
    let mine = shares
        .iter()
        .find(|s| s.spec.host_path == busy.to_string_lossy());
    t.check(
        "share-list says which container uses a share; removing it meanwhile is refused",
        mine.is_some_and(|s| s.used_by == ["b-busy"])
            && in_use
                .as_ref()
                .is_err_and(|e| e.contains("in use - [b-busy]")),
        (&mine, &in_use),
    );
    rig.vm.release("b-busy");
    t.check(
        "released, the share can go",
        rig.host.unshare(&mut rig.vm, &busy).is_ok(),
        (),
    );
    let fault = refused(
        rig,
        "b-gone",
        vec![bind(&busy.to_string_lossy(), "/m", true)],
    );
    t.check(
        "and a bind from it is then outside every share",
        fault
            .as_ref()
            .is_some_and(|f| f.message.contains("is not in a directory the host shares")),
        &fault,
    );
    // What the agent refuses of the engine.
    let add = |rig: &mut Rig, path: &str, tag: &str, name: &str| {
        let spec = ShareSpec {
            host_path: path.to_owned(),
            tag: tag.to_owned(),
            name: Some(name.to_owned()),
            read_only: false,
        };
        rig.vm.call(Op::ShareAdd(spec)).map_err(|fault| fault.code)
    };
    t.check(
        "share-add: an unknown device, a directory the device does not show, a name that is a path",
        add(rig, "/x", "no-such-tag", "a") == Err(ErrorCode::Host)
            && add(rig, "/x", TAG, "not-there") == Err(ErrorCode::NotFound)
            && add(rig, "/x", TAG, "../..") == Err(ErrorCode::Invalid),
        (),
    );
}
