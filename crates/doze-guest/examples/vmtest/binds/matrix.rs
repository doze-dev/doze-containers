//! The mount matrix: read-only and read-write, a file, nested and overlapping binds, special files,
//! propagation.

use doze_runspec::{ContainerRequest, Mount, Propagation};

use super::{Rig, bind};
use crate::scenarios::Tally;
use crate::shell;

fn read(path: &std::path::Path) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|e| format!("<{e}>"))
}

pub(crate) fn matrix(rig: &mut Rig, t: &mut Tally) {
    println!("the mount matrix");
    let tree = rig.fresh("matrix");
    std::fs::create_dir_all(tree.join("sub/deep")).unwrap();
    std::fs::write(tree.join("from-mac.txt"), "written on the Mac\n").unwrap();
    std::fs::write(tree.join("sub/inner.txt"), "inner\n").unwrap();
    std::fs::write(tree.join("one-file.conf"), "key=1\n").unwrap();

    // Read-write: both sides see what the other wrote, at once.
    let mount = rig.bound(&tree, "/work", false);
    let (exit, out, err) = rig.sh(
        "cat /work/from-mac.txt && echo from the container > /work/from-container.txt && grep ' /work ' /proc/self/mountinfo | cut -d' ' -f5-; echo read-ahead $(cat /sys/class/bdi/0:$(($(stat -c %d /work) & 255))/read_ahead_kb)",
        vec![mount.clone()],
    );
    t.check(
        "a directory read-write: the Mac's file is read, the container's file is on the Mac",
        exit.code == 0
            && out.starts_with("written on the Mac\n")
            && read(&tree.join("from-container.txt")) == "from the container\n",
        (&out, &err),
    );
    t.check(
        "the bind is a virtio-fs mount, nosuid and nodev, with the agent's read-ahead",
        out.contains("virtiofs")
            && out.contains("nosuid")
            && out.contains("nodev")
            && out.contains("read-ahead 4096"),
        &out,
    );

    // Read-only.
    let read_only = bind(&tree.to_string_lossy(), "/work", true);
    let (_, out, err) = rig.sh(
        "cat /work/sub/inner.txt; echo x > /work/no.txt; echo x >> /work/from-mac.txt; rm /work/from-mac.txt; mkdir /work/d; true",
        vec![read_only],
    );
    t.check(
        "a directory read-only: read works, every write is refused, the Mac's tree is as it was",
        out == "inner\n"
            && err.matches("Read-only file system").count() == 4
            && !tree.join("no.txt").exists()
            && read(&tree.join("from-mac.txt")) == "written on the Mac\n",
        (&out, &err),
    );

    // One file, read-write and read-only.
    let file = tree.join("one-file.conf");
    let source = rig.host.source(&mut rig.vm, &file, false).unwrap();
    let (exit, out, err) = rig.sh(
        "test -f /etc/app.conf && cat /etc/app.conf && echo key=2 >> /etc/app.conf && ls /etc/hostname >/dev/null && echo fine",
        vec![bind(&source, "/etc/app.conf", false)],
    );
    t.check(
        "a single file: it is a file in the container, and an append reaches the Mac",
        exit.code == 0 && out == "key=1\nfine\n" && read(&file) == "key=1\nkey=2\n",
        (&out, &err),
    );
    let (_, out, err) = rig.sh(
        "cat /app.conf; echo x >> /app.conf; true",
        vec![bind(&source, "/app.conf", true)],
    );
    t.check(
        "a single file read-only",
        out == "key=1\nkey=2\n" && err.contains("Read-only file system"),
        (&out, &err),
    );
    nested(rig, t, &tree);
    special(rig, t);
    propagation(rig, t, &tree);
}

fn nested(rig: &mut Rig, t: &mut Tally, tree: &std::path::Path) {
    let other = rig.fresh("other");
    std::fs::write(other.join("other.txt"), "the other tree\n").unwrap();
    let tree_text = tree.to_string_lossy().into_owned();
    let other_source = rig.host.source(&mut rig.vm, &other, false).unwrap();
    let mounts = vec![
        // Given deepest first: the plan sorts them.
        bind(&other_source, "/work/sub/deep", false),
        Mount::Volume {
            name: None,
            target: "/work/node_modules".into(),
            read_only: false,
            nocopy: false,
            subpath: None,
        },
        Mount::Tmpfs {
            target: "/work/tmp".into(),
            size_bytes: 0,
            mode: 0,
            read_only: false,
        },
        bind(&format!("{tree_text}/sub"), "/work/again", true),
        bind(&tree_text, "/work", false),
    ];
    let script = "cat /work/sub/deep/other.txt /work/again/inner.txt; echo in-volume > /work/node_modules/m.js; echo in-tmpfs > /work/tmp/t; echo late > /work/sub/late.txt; cat /work/again/late.txt; echo x > /work/again/no 2>&1; grep -c ' /work' /proc/self/mountinfo; awk '$5 ~ /^\\/work/ {print $5, $9}' /proc/self/mountinfo | sort";
    let (exit, out, err) = rig.sh(script, mounts);
    let lines: Vec<&str> = out.lines().collect();
    t.check(
        "nested: a bind under a bind, a volume and a tmpfs under a bind, and the same directory twice",
        exit.code == 0
            && lines.get(..3) == Some(&["the other tree", "inner", "late"])
            && err.contains("Read-only file system")
            && lines.get(3) == Some(&"5"),
        (&out, &err),
    );
    t.check(
        "the volume's and the tmpfs's files are not on the Mac; their mount points are (as under Docker)",
        tree.join("node_modules").is_dir()
            && tree.join("tmp").is_dir()
            && std::fs::read_dir(tree.join("node_modules")).unwrap().count() == 0
            && !tree.join("tmp/t").exists()
            && tree.join("sub/late.txt").exists(),
        std::fs::read_dir(tree).unwrap().count(),
    );
    t.check(
        "an overlapping bind sees the other's write at once (one file, two paths)",
        lines.get(2) == Some(&"late"),
        &out,
    );
    // A mount point that is missing under a read-only bind cannot be made: Docker fails the same way.
    let lone = rig.fresh("lone");
    let lone_text = lone.to_string_lossy().into_owned();
    rig.host.source(&mut rig.vm, &lone, false).unwrap();
    let request = ContainerRequest {
        mounts: vec![
            bind(&lone_text, "/ro", true),
            bind(&other_source, "/ro/missing", false),
        ],
        ..shell("true")
    };
    rig.vm.prepare("b-ro-nested", &rig.tools);
    let spec = rig.vm.spec("b-ro-nested", &rig.tools, &request);
    let fault = rig.vm.start("b-ro-nested", spec).unwrap_err();
    rig.vm.release("b-ro-nested");
    t.check(
        "a bind under a read-only bind whose mount point is missing is refused (read-only file system)",
        fault.message.contains("read-only file system") && fault.exit_code == Some(125),
        &fault,
    );
}

/// Sockets and fifos inside a shared directory.
fn special(rig: &mut Rig, t: &mut Tally) {
    let tree = rig.fresh("special");
    let made = std::process::Command::new("mkfifo")
        .arg(tree.join("mac.fifo"))
        .status()
        .unwrap();
    assert!(made.success());
    let listener = std::os::unix::net::UnixListener::bind(tree.join("mac.sock")).unwrap();
    listener.set_nonblocking(true).unwrap();
    let mount = rig.bound(&tree, "/s", false);
    let script = r#"
import os, socket, stat, threading
def kind(p):
    try: return stat.filemode(os.lstat(p).st_mode)[0]
    except OSError as e: return e.strerror
print("mac sock before the directory is listed:", kind("/s/mac.sock"))
print(sorted(os.listdir("/s")))
print("mac fifo:", kind("/s/mac.fifo"))
print("mac sock:", kind("/s/mac.sock"))
# A fifo made here, used between two processes of the guest.
os.mkfifo("/s/guest.fifo")
def writer():
    with open("/s/guest.fifo", "w") as f: f.write("through the fifo")
threading.Thread(target=writer).start()
print("fifo:", open("/s/guest.fifo").read())
# A socket made here: bound in the shared directory, connected to from this guest.
server = socket.socket(socket.AF_UNIX)
try:
    server.bind("/s/guest.sock"); server.listen(1)
    client = socket.socket(socket.AF_UNIX); client.connect("/s/guest.sock")
    conn, _ = server.accept(); client.sendall(b"through the socket"); print("socket:", conn.recv(100).decode())
except OSError as e: print("socket: failed", e)
# The Mac's listening socket cannot be connected to from here: a socket is a thing of one kernel.
try:
    c = socket.socket(socket.AF_UNIX); c.connect("/s/mac.sock"); print("mac socket: connected")
except OSError as e: print("mac socket:", e.strerror)
"#;
    let (exit, out, err) = rig.py(script, vec![mount]);
    t.check(
        "a fifo and a socket made on the Mac show as a fifo and a socket",
        out.contains("['mac.fifo', 'mac.sock']")
            && out.contains("mac fifo: p")
            && out.contains("mac sock: s"),
        (&out, &err),
    );
    t.check(
        "a fifo made in the container works between guest processes",
        out.contains("fifo: through the fifo"),
        (&out, &err),
    );
    t.check(
        "a socket bound in the shared directory works between guest processes",
        out.contains("socket: through the socket"),
        (&out, &err),
    );
    t.check(
        "the Mac's own listening socket cannot be connected to (Connection refused): a socket is one kernel's",
        exit.code == 0 && out.contains("mac socket: Connection refused"),
        (&out, &err),
    );
    let kinds = |name: &str| {
        use std::os::unix::fs::FileTypeExt;
        let kind = std::fs::symlink_metadata(tree.join(name)).map(|m| m.file_type());
        kind.map(|k| (k.is_fifo(), k.is_socket())).ok()
    };
    let before = out.lines().next().unwrap_or_default();
    println!("    {before}");
    println!(
        "    on the Mac afterwards: guest.fifo (fifo, socket) = {:?}, guest.sock = {:?}",
        kinds("guest.fifo"),
        kinds("guest.sock")
    );
    drop(listener);
}

fn propagation(rig: &mut Rig, t: &mut Tally, tree: &std::path::Path) {
    let tree_text = tree.to_string_lossy().into_owned();
    let with = |propagation, target: &str| Mount::Bind {
        source: tree_text.clone(),
        target: target.to_owned(),
        read_only: false,
        propagation: Some(propagation),
    };
    let mounts = vec![
        with(Propagation::RShared, "/shared"),
        with(Propagation::RSlave, "/slave"),
        with(Propagation::Private, "/private"),
    ];
    let script = "for m in shared slave private; do awk -v m=/$m '$5 == m {print m, $7}' /proc/self/mountinfo; done; cat /shared/from-mac.txt";
    let (exit, out, err) = rig.sh(script, mounts);
    let lines: Vec<&str> = out.lines().collect();
    t.check(
        "propagation: rshared is a shared mount, private is not, and each shows the tree",
        exit.code == 0
            && lines
                .first()
                .is_some_and(|l| l.starts_with("/shared shared:"))
            && lines.get(2) == Some(&"/private -")
            && out.ends_with("written on the Mac\n"),
        (&out, &err),
    );
    println!(
        "    rslave shows as: {:?} (there is no mount of the Mac's to be a slave of)",
        lines.get(1)
    );
}
