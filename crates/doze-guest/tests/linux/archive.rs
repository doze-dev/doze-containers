//! A container's files, in and out, held to what the Docker engine on this machine answered for the same
//! requests: `tests/cp-golden/cases.txt` is what is asked, `recorded/NAME.txt` what Docker said
//! (`guest-boot/record-cp.py` makes them), and every line must agree, except where `on_purpose` says why not.

mod cases;
mod hostile;

use std::collections::BTreeMap;
use std::path::PathBuf;

use doze_containers_proto::guest::ChangeKind;
use doze_containers_proto::{ErrorCode, Fault};
use doze_runspec::{ContainerRequest, Mount};

use crate::volumes::volume;
use crate::{Agent, request, rootfs};
use cases::{Case, Step, parse_cases, stat_line};
pub(crate) use cases::{build_tar, listing};

pub(crate) fn golden(name: &str) -> String {
    let dir =
        std::env::var("DOZE_CP_GOLDEN").expect("DOZE_CP_GOLDEN (run guest-boot/test-linux.sh)");
    let path = PathBuf::from(dir).join(name);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// A refusal as two lines: the status Docker's API would answer with for the agent's code, and the sentence.
fn refusal(fault: &Fault, container: &str) -> Vec<String> {
    let status = match fault.code {
        ErrorCode::NotFound => 404,
        ErrorCode::Invalid => 400,
        ErrorCode::Conflict => 409,
        _ => 500,
    };
    vec![
        format!("status {status}"),
        format!("message {}", fault.message.replace(container, "ID")),
    ]
}

pub(crate) struct Containers {
    pub(crate) agent: Agent,
    /// The user each container runs as, when it is not root: what an engine gives `copyUIDGID`.
    users: BTreeMap<String, String>,
}

/// Runs a script of the golden directory in a container, as root, and gives what it printed.
pub(crate) fn script(agent: &mut Agent, container: &str, file: &str, arguments: &[&str]) -> String {
    let mut command = vec![
        "/bin/sh".to_owned(),
        "-c".to_owned(),
        golden(file),
        file.to_owned(),
    ];
    command.extend(arguments.iter().map(|argument| (*argument).to_owned()));
    let asked = ContainerRequest {
        command: Some(command),
        user: Some("0".to_owned()),
        ..ContainerRequest::default()
    };
    let stdio = agent
        .exec(container, &asked)
        .unwrap_or_else(|f| panic!("{}", f.message));
    let (exit, out, err) = agent.wait(&stdio);
    assert_eq!(exit.code, 0, "{file} in {container}: {out}{err}");
    out
}

impl Containers {
    /// The four containers `record-cp.py` makes on Docker, made the same way on the agent.
    pub(crate) fn start(name: &str) -> Self {
        let mut agent = Agent::start(name);
        let tmpfs = || Mount::Tmpfs {
            target: "/tmpfs".to_owned(),
            size_bytes: 0,
            mode: 0,
            read_only: false,
        };
        let read_only_volume = Mount::Volume {
            name: Some("cp-rovol".to_owned()),
            target: "/rovol".to_owned(),
            read_only: true,
            nocopy: false,
            subpath: None,
        };
        let sleep = |mounts: Vec<Mount>| ContainerRequest {
            mounts,
            ..request("sleep 100000")
        };
        let begin = |agent: &mut Agent, id: &str, read_only: bool, asked: &ContainerRequest| {
            agent.prepare_layers(id, &[rootfs()], read_only).unwrap();
            agent
                .begin(id, asked)
                .unwrap_or_else(|f| panic!("{id}: {}", f.message))
        };
        begin(
            &mut agent,
            "cp-main",
            false,
            &sleep(vec![volume("cp-vol", "/vol"), tmpfs()]),
        );
        let user = ContainerRequest {
            user: Some("1000:1000".to_owned()),
            ..sleep(Vec::new())
        };
        begin(&mut agent, "cp-user", false, &user);
        let read_only = ContainerRequest {
            read_only_rootfs: true,
            ..sleep(vec![volume("cp-ro-vol", "/vol"), read_only_volume])
        };
        begin(&mut agent, "cp-ro", true, &read_only);
        script(&mut agent, "cp-main", "fixture.sh", &["/fx"]);
        script(&mut agent, "cp-user", "fixture.sh", &["/fx"]);
        script(&mut agent, "cp-ro", "fixture.sh", &["/vol/fx"]);
        // The stopped one runs the fixture as its command and exits.
        let fixture = ContainerRequest {
            command: Some(
                ["/bin/sh", "-c", &golden("fixture.sh"), "fixture", "/fx"]
                    .map(str::to_owned)
                    .to_vec(),
            ),
            mounts: vec![volume("cp-stopped-vol", "/vol"), tmpfs()],
            ..ContainerRequest::default()
        };
        let stdio = begin(&mut agent, "cp-stopped", false, &fixture);
        let (exit, out, err) = agent.wait(&stdio);
        assert_eq!(
            exit.code, 0,
            "the fixture in the stopped container: {out}{err}"
        );
        let users = BTreeMap::from([("cp-user".to_owned(), "1000:1000".to_owned())]);
        Self { agent, users }
    }

    fn run(&mut self, case: &Case) -> Vec<String> {
        let container = format!("cp-{}", case.on);
        let mut out = Vec::new();
        for step in &case.steps {
            match step {
                Step::Show(paths) => {
                    let paths: Vec<&str> = paths.iter().map(String::as_str).collect();
                    let shown = script(&mut self.agent, &container, "manifest.sh", &paths);
                    out.extend(shown.lines().map(str::to_owned));
                }
                Step::Stat(path) => match self.agent.client.archive_stat(&container, path) {
                    Ok(stat) => out.extend(["status 200".to_owned(), stat_line(&stat)]),
                    Err(fault) => out.extend(refusal(&fault, &container)),
                },
                Step::Get(path) => match self.agent.client.archive_get(&container, path) {
                    Ok((stat, tar)) => {
                        out.extend(["status 200".to_owned(), stat_line(&stat)]);
                        out.extend(listing(&tar));
                    }
                    Err(fault) => out.extend(refusal(&fault, &container)),
                },
                Step::Put { path, flags, tar } => {
                    let has = |flag: &str| flags.iter().any(|f| f == flag);
                    // What Docker's `copyUIDGID` means: the container's own user, if it has one.
                    let chown = has("copy-uidgid")
                        .then(|| self.users.get(&container))
                        .flatten();
                    let options = (has("no-overwrite"), chown.map(String::as_str));
                    match self
                        .agent
                        .client
                        .archive_put(&container, path, tar, options)
                    {
                        Ok(()) => out.push("status 200".to_owned()),
                        Err(fault) => out.extend(refusal(&fault, &container)),
                    }
                }
            }
        }
        out
    }
}

/// Where the agent's answer is not Docker's, and why. Gives what the agent is expected to say instead of
/// the recorded lines; `None` is "as recorded".
fn on_purpose(case: &str, recorded: &[String]) -> Option<Vec<String>> {
    let lines = |text: &[&str]| {
        text.iter()
            .map(|line| (*line).to_owned())
            .collect::<Vec<_>>()
    };
    let with_status = |status: &str| {
        let mut changed = recorded.to_vec();
        changed[0] = format!("status {status}");
        changed
    };
    Some(match case {
        // Docker answers 500 to a request it refuses by a rule of its own; to the agent that is the
        // request's fault (`invalid`, or `conflict` where something is in the way). The sentence is the same.
        "hostile-dotdot" | "hostile-symlink-climb" | "hostile-hardlink-outside" => {
            with_status("400")
        }
        "put-dir-over-file-refused" | "put-file-over-dir-refused" => with_status("409"),
        // Docker's sentence for a hard link whose target is not there names the directory, which is there.
        "hostile-hardlink-absolute" => {
            let mut changed = recorded.to_vec();
            changed[1] =
                "message the hard link /fx/p20/stolen2 names /fx/p20/fx-outside/secret, which is \
                          not in container ID"
                    .to_owned();
            changed
        }
        // Not built: a container that does not run has no mounts, and the agent does not make them for a
        // copy as Docker does. Its root alone is seen: the volume's mount point is an empty directory.
        "stat-stopped-volume" => lines(&[
            "status 404",
            "message Could not find the file /vol/seed in container ID",
        ]),
        "get-stopped-volume" => lines(&[
            "status 200",
            "stat name=vol size=- mode=2147484141 mtime=now linkTarget=",
            "entry dir vol/ 755 0:0 size=0 mtime=now",
        ]),
        // A tmpfs of a running container: neither engine looks into it. Docker shows the directory under
        // the mount (0755); the agent, which cannot see under a mount, shows the mount's own mode (1777).
        "get-tmpfs" => lines(&[
            "status 200",
            "stat name=tmpfs size=- mode=2148532735 mtime=now linkTarget=",
            "entry dir tmpfs/ 1777 0:0 size=0 mtime=now",
        ]),
        // Docker writes under the mount, where the container never sees it (the recorded manifest shows
        // nothing arrived). The agent refuses.
        "put-tmpfs" => {
            let mut changed = lines(&[
                "status 400",
                "message /tmpfs is a mount of the container that copy does not write into (a tmpfs or a \
                 kernel file system)",
            ]);
            changed.extend(recorded.iter().skip(1).cloned());
            changed
        }
        _ => return None,
    })
}

#[test]
#[ignore = "needs root, cgroup v2 and a rootfs: run spikes/e0-containers/guest-boot/test-linux.sh"]
fn copy_answers_what_docker_answers() {
    let mut containers = Containers::start("cp-cases");
    let cases = parse_cases(&golden("cases.txt"));
    assert!(cases.len() >= 70, "{} cases", cases.len());
    let mut wrong = Vec::new();
    let mut differing = 0;
    for case in &cases {
        let recorded: Vec<String> = golden(&format!("recorded/{}.txt", case.name))
            .lines()
            .map(str::to_owned)
            .collect();
        let expected = on_purpose(&case.name, &recorded);
        differing += usize::from(expected.is_some());
        let expected = expected.unwrap_or(recorded);
        let got = containers.run(case);
        if got != expected {
            wrong.push(format!(
                "== {}\n-- the agent\n{}\n-- expected\n{}",
                case.name,
                got.join("\n"),
                expected.join("\n")
            ));
        }
    }
    assert!(
        wrong.is_empty(),
        "{} of {} cases:\n{}",
        wrong.len(),
        cases.len(),
        wrong.join("\n")
    );
    println!(
        "{} cases agree with Docker, {differing} of them differing on purpose",
        cases.len()
    );
    containers.agent.shutdown();
}

/// The script of known changes, on a root that has what an alpine image has where the script looks.
fn diff_layer() -> String {
    let layer = PathBuf::from("/run/doze-guest-test/diff-layer");
    let _ = std::fs::remove_dir_all(&layer);
    for dir in [
        "media/cdrom",
        "media/floppy",
        "media/usb",
        "srv",
        "var/spool",
        "home",
        "opt",
    ] {
        std::fs::create_dir_all(layer.join(dir)).unwrap();
    }
    std::os::unix::fs::symlink("/etc/crontabs", layer.join("var/spool/cron")).unwrap();
    std::os::unix::fs::symlink("../mail", layer.join("var/spool/mail")).unwrap();
    layer.display().to_string()
}

#[test]
#[ignore = "needs root, cgroup v2 and a rootfs: run spikes/e0-containers/guest-boot/test-linux.sh"]
fn changes_are_what_docker_diff_reports() {
    let mut agent = Agent::start("cp-diff");
    agent
        .prepare_layers("diff", &[rootfs(), diff_layer()], false)
        .unwrap();
    // Before anything ran: nothing, not even the mount points a start will make.
    assert_eq!(agent.client.changes("diff", false).unwrap(), Vec::new());
    let asked = ContainerRequest {
        command: Some(
            ["/bin/sh", "-c", &golden("diff-script.sh")]
                .map(str::to_owned)
                .to_vec(),
        ),
        ..ContainerRequest::default()
    };
    let stdio = agent.begin("diff", &asked).unwrap();
    let (exit, out, err) = agent.wait(&stdio);
    assert_eq!(exit.code, 0, "{out}{err}");
    let shown = |agent: &mut Agent, streamed: bool| -> Vec<String> {
        let all = agent.client.changes("diff", streamed).unwrap();
        let mut lines: Vec<String> = all
            .iter()
            .map(|change| {
                let letter = match change.kind {
                    ChangeKind::Modified => 'C',
                    ChangeKind::Added => 'A',
                    ChangeKind::Deleted => 'D',
                };
                format!("{letter} {}", change.path)
            })
            .collect();
        // The recorded list is sorted as text, letter first.
        lines.sort();
        lines
    };
    let recorded: Vec<String> = golden("recorded/diff.txt")
        .lines()
        .map(str::to_owned)
        .collect();
    assert_eq!(shown(&mut agent, false), recorded);
    // The same list over a stream of its own, for a list too long for one answer.
    assert_eq!(shown(&mut agent, true), recorded);
    // A ticket in use, and a container that is not there.
    assert_eq!(
        agent.client.changes("nope", false).unwrap_err().code,
        ErrorCode::NotFound
    );
    agent.release("diff");
    agent.shutdown();
}
