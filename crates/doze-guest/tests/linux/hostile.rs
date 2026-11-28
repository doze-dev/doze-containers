//! What a hostile image could try against the agent, tried.

use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};

use doze_containers_proto::ErrorCode;
use doze_containers_proto::guest::{LayerSource, Op};
use doze_runspec::{ContainerRequest, Mount};

use crate::{Agent, request, rootfs};

/// A layer to stack on the root file system, made of (path, symlink target) pairs.
fn layer(name: &str, links: &[(&str, &str)]) -> String {
    let dir = PathBuf::from(format!("/run/doze-guest-test/hostile-{name}"));
    let _ = std::fs::remove_dir_all(&dir);
    for (path, target) in links {
        let at = dir.join(path);
        std::fs::create_dir_all(at.parent().unwrap()).unwrap();
        symlink(target, at).unwrap();
    }
    dir.display().to_string()
}

#[test]
#[ignore = "needs root, cgroup v2 and a rootfs: run spikes/e0-containers/guest-boot/test-linux.sh"]
fn symlinks_in_the_image_lead_nowhere_outside_it() {
    // On the agent's side of things, these are real files and directories with real content.
    let outside = Path::new("/run/doze-guest-test/outside");
    let _ = std::fs::remove_dir_all(outside);
    for name in ["tmp", "cwd", "bound"] {
        std::fs::create_dir_all(outside.join(name)).unwrap();
    }
    for name in ["hosts", "hostname"] {
        std::fs::write(outside.join(name), "untouched\n").unwrap();
    }
    let up = "../../../../../../../../../../run/doze-guest-test/outside";
    // The image puts symlinks to them where the agent mounts and creates: the generated files, a tmpfs, the
    // working directory, and a bind mount's target. Absolute ones and ones that climb.
    let links = [
        ("etc/hosts", "/run/doze-guest-test/outside/hosts"),
        ("etc/hostname", &format!("{up}/hostname")[..]),
        ("scratch", "/run/doze-guest-test/outside/tmp"),
        ("work", &format!("{up}/cwd")[..]),
        ("mnt/target", "/run/doze-guest-test/outside/bound"),
    ];
    let hostile = layer("links", &links);
    std::fs::create_dir_all("/run/doze-guest-test/outside-source").unwrap();
    std::fs::write(
        "/run/doze-guest-test/outside-source/marker",
        "from the bind\n",
    )
    .unwrap();
    let mut agent = Agent::start("hostile");
    agent
        .prepare_layers("c", &[rootfs(), hostile], false)
        .unwrap();
    let asked = ContainerRequest {
        hostname: Some("evil".into()),
        mounts: vec![
            Mount::Tmpfs {
                target: "/scratch".into(),
                size_bytes: 0,
                mode: 0,
                read_only: false,
            },
            Mount::Bind {
                source: "/run/doze-guest-test/outside-source".into(),
                target: "/mnt/target".into(),
                read_only: false,
                propagation: None,
            },
        ],
        working_dir: Some("/work/sub".into()),
        ..request(
            "echo written > /scratch/x; echo written > /mnt/target/y; pwd; cat /etc/hostname; cd /run/doze-guest-test/outside; ls tmp cwd bound; grep -c /run/doze-guest-test/outside /proc/self/mountinfo",
        )
    };
    let stdio = agent
        .begin("c", &asked)
        .unwrap_or_else(|fault| panic!("{}", fault.message));
    let (exit, out, err) = agent.wait(&stdio);
    assert_eq!(exit.code, 0, "{out}{err}");
    // Inside, each symlink led to a path within the container's own root, which the agent made there: four
    // mounts and the working directory, all under the container's /run/doze-guest-test/outside.
    assert_eq!(
        out,
        "/run/doze-guest-test/outside/cwd/sub\nevil\nbound:\nmarker\ny\n\ncwd:\nsub\n\ntmp:\nx\n4\n",
        "{err}"
    );
    // Outside, nothing was mounted on, written to or created.
    for name in ["hosts", "hostname"] {
        assert_eq!(
            std::fs::read_to_string(outside.join(name)).unwrap(),
            "untouched\n"
        );
    }
    for name in ["tmp", "cwd", "bound"] {
        assert_eq!(
            std::fs::read_dir(outside.join(name)).unwrap().count(),
            0,
            "nothing was made in the agent's {name}"
        );
    }
    let mounts = std::fs::read_to_string(format!("/proc/{}/mountinfo", agent.pid())).unwrap();
    assert!(
        !mounts.contains("/outside"),
        "nothing was mounted on the agent's side:\n{mounts}"
    );
    assert_eq!(
        std::fs::read_dir("/run/doze-guest-test/outside-source")
            .unwrap()
            .count(),
        2,
        "the bind is the bind: marker and y"
    );
    agent.release("c");
    agent.shutdown();
}

#[test]
#[ignore = "needs root, cgroup v2 and a rootfs: run spikes/e0-containers/guest-boot/test-linux.sh"]
fn proc_and_sys_must_be_real_directories() {
    // With /proc a symlink, the masks over /proc/kcore and friends would land somewhere else and the real ones
    // would be mounted wherever the image likes. runc refuses such an image; so does the agent.
    for (name, path) in [("proc", "proc"), ("sys", "sys")] {
        let hostile = layer(name, &[(path, "/tmp")]);
        let mut agent = Agent::start(&format!("hostile-{name}"));
        agent
            .prepare_layers("c", &[rootfs(), hostile], false)
            .unwrap();
        let fault = agent.begin("c", &request("true")).unwrap_err();
        assert_eq!(fault.code, ErrorCode::Host);
        assert!(
            fault.message.contains(&format!("at /{path}")),
            "{}",
            fault.message
        );
        agent.release("c");
        agent.shutdown();
    }
}

#[test]
#[ignore = "needs root, cgroup v2 and a rootfs: run spikes/e0-containers/guest-boot/test-linux.sh"]
fn odd_files_where_the_agent_reads_do_not_hang_or_fool_it() {
    // /etc/passwd as a FIFO would block a naive reader for ever (and with it the agent, which waits for the
    // start); /etc/group as a symlink to an endless device would never finish. Both read as "no entries".
    let base = PathBuf::from("/run/doze-guest-test/hostile-files");
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(base.join("etc")).unwrap();
    let fifo = std::process::Command::new("mkfifo")
        .arg(base.join("etc/passwd"))
        .status()
        .unwrap();
    assert!(fifo.success());
    symlink("/dev/zero", base.join("etc/group")).unwrap();
    let mut agent = Agent::start("hostile-files");
    agent
        .prepare_layers("c", &[rootfs(), base.display().to_string()], false)
        .unwrap();
    let stdio = agent
        .begin(
            "c",
            &request("grep Uid /proc/self/status | tr -s '\\t' ' '; echo $HOME"),
        )
        .unwrap();
    assert_eq!(agent.wait(&stdio).1, "Uid: 0 0 0 0\n/\n");
    let fault = agent
        .begin(
            "c",
            &ContainerRequest {
                user: Some("app".into()),
                ..request("true")
            },
        )
        .unwrap_err();
    assert!(
        fault.message.contains("unable to find user app"),
        "{}",
        fault.message
    );
    agent.release("c");
    agent.shutdown();
}

#[test]
#[ignore = "needs root, cgroup v2 and a rootfs: run spikes/e0-containers/guest-boot/test-linux.sh"]
fn names_from_the_engine_cannot_leave_their_directories() {
    let mut agent = Agent::start("names");
    for id in ["../x", "a/b", "", ".", "..", "/etc"] {
        let fault = agent.prepare_layers(id, &[rootfs()], false).unwrap_err();
        assert_eq!(fault.code, ErrorCode::Invalid, "{id:?}");
    }
    for device in ["/etc/passwd", "/dev/../etc/passwd", "relative/path"] {
        let layers = vec![LayerSource::Device {
            device: device.to_owned(),
        }];
        let fault = agent
            .call(Op::Prepare {
                container: "c".into(),
                layers,
                read_only: false,
            })
            .unwrap_err();
        assert_eq!(fault.code, ErrorCode::Invalid, "{device:?}");
    }
    let unknown = vec![LayerSource::Device {
        device: "no-such-serial".into(),
    }];
    let fault = agent
        .call(Op::Prepare {
            container: "c".into(),
            layers: unknown,
            read_only: false,
        })
        .unwrap_err();
    assert_eq!(
        (fault.code, fault.message.as_str()),
        (
            ErrorCode::NotFound,
            "no block device has the serial \"no-such-serial\""
        )
    );
    assert_eq!(std::fs::read_dir(agent.state.join("c")).unwrap().count(), 0);
    // The agent's binary cannot be read through a process that is on its way into a container.
    agent.prepare("c");
    let stdio = agent
        .begin(
            "c",
            &request("ls -l /proc/1/exe; cat /proc/1/cmdline | tr '\\0' ' '"),
        )
        .unwrap();
    let (_, out, _) = agent.wait(&stdio);
    assert!(
        out.contains("-> /bin/busybox") && !out.contains("doze-guest"),
        "{out}"
    );
    agent.release("c");
    agent.shutdown();
}
