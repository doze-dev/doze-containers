//! The job's names and plist held byte for byte, and the plans over every starting state, carried out on a model
//! of the machine that fails as the real one does (a bootstrap of a loaded job, a link onto a taken name).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;

use doze_containers_client::dirs::Dirs;

use super::*;

const USER: &str = "/Users/me";
const UID: u32 = 501;

fn job() -> Job {
    Job::engine(
        Path::new("/Users/me/.doze"),
        Path::new(USER),
        Path::new("/var/folders/x/T"),
        Path::new("/Users/me/.doze/containers/engine/0.3.0-abcdef012345"),
    )
}

#[test]
fn the_default_homes_job_is_these_names_and_this_command_line() {
    let job = job();
    assert_eq!(job.label, "dev.doze.containers");
    assert_eq!(SOCKET_NAME, "Listener");
    assert_eq!(
        job.program,
        Path::new("/Users/me/.doze/containers/engine/0.3.0-abcdef012345/doze-containersd")
    );
    assert_eq!(
        job.arguments,
        [
            "--launchd",
            "--home",
            "/Users/me/.doze",
            "--run",
            "/Users/me/.doze/containers/run",
            "--assets",
            "/Users/me/.doze/containers/engine/0.3.0-abcdef012345",
        ]
    );
    assert_eq!(
        job.socket,
        Path::new("/Users/me/.doze/containers/run/engine.sock")
    );
    assert_eq!(
        job.docker_link(),
        Path::new("/Users/me/.doze/containers/run/docker.sock")
    );
    assert_eq!(
        agent_file(Path::new(USER), &job.label),
        Path::new("/Users/me/Library/LaunchAgents/dev.doze.containers.plist")
    );
    assert_eq!(domain(UID), "gui/501");
}

/// Another home has a label of its own, by the hash that names its run directory when that falls back: a test's
/// engine never takes the person's job, and the two names of one home agree.
#[test]
fn another_home_has_its_own_label_by_the_run_directorys_hash() {
    let home = format!("/{}", "a".repeat(90));
    let label = label_for(Path::new(&home), Path::new(USER));
    let hash = label
        .strip_prefix("dev.doze.containers.")
        .expect("a hashed label");
    assert_eq!(hash.len(), 16);
    let dirs = Dirs::under(Path::new(&home), Path::new("/tmp"));
    assert!(dirs.run_fell_back);
    assert_eq!(dirs.run, Path::new(&format!("/tmp/doze-containers-{hash}")));
    let job = Job::engine(
        Path::new(&home),
        Path::new(USER),
        Path::new("/tmp"),
        Path::new("/e"),
    );
    assert_eq!(job.label, label);
    assert_eq!(
        job.socket,
        dirs.run.join("engine.sock"),
        "launchd listens where the daemon looks"
    );
    assert!(
        job.arguments
            .windows(2)
            .any(|w| w[0] == "--run" && Path::new(&w[1]) == dirs.run)
    );
    assert_ne!(
        label_for(Path::new("/Users/me/.doze-test"), Path::new(USER)),
        label_for(Path::new("/Users/me/.doze-other"), Path::new(USER))
    );
}

/// The plist, byte for byte: what launchd is given is this file and nothing else.
#[test]
fn the_plist_is_this_file() {
    let golden = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>Label</key>
	<string>dev.doze.containers</string>
	<key>ProgramArguments</key>
	<array>
		<string>/Users/me/.doze/containers/engine/0.3.0-abcdef012345/doze-containersd</string>
		<string>--launchd</string>
		<string>--home</string>
		<string>/Users/me/.doze</string>
		<string>--run</string>
		<string>/Users/me/.doze/containers/run</string>
		<string>--assets</string>
		<string>/Users/me/.doze/containers/engine/0.3.0-abcdef012345</string>
	</array>
	<key>Sockets</key>
	<dict>
		<key>Listener</key>
		<dict>
			<key>SockPathName</key>
			<string>/Users/me/.doze/containers/run/engine.sock</string>
			<key>SockPathMode</key>
			<integer>384</integer>
		</dict>
	</dict>
	<key>ThrottleInterval</key>
	<integer>1</integer>
	<key>AbandonProcessGroup</key>
	<true/>
	<key>ProcessType</key>
	<string>Background</string>
</dict>
</plist>
"#;
    assert_eq!(job().plist(), golden);
    assert!(!golden.contains("RunAtLoad") && !golden.contains("KeepAlive"));
}

#[test]
fn a_path_with_markup_in_it_is_written_as_text() {
    let home = Path::new("/Users/me/R&D <lab>/.doze");
    let job = Job::engine(home, Path::new(USER), Path::new("/tmp"), Path::new("/e"));
    let plist = job.plist();
    assert!(
        plist.contains("<string>/Users/me/R&amp;D &lt;lab&gt;/.doze</string>"),
        "{plist}"
    );
    assert!(!plist.contains("R&D"));
}

fn states() -> Vec<Machine> {
    let mut all = Vec::new();
    for file in [File::Absent, File::Same, File::Different] {
        for loaded in [false, true] {
            for (run_dir, docker_link) in [
                (false, Link::Absent),
                (true, Link::Absent),
                (true, Link::Right),
                (true, Link::Other),
            ] {
                all.push(Machine {
                    file,
                    loaded,
                    run_dir,
                    docker_link,
                });
            }
        }
    }
    all
}

/// The machine after `steps`, failing where the real one would.
// WHY: the model of the machine is one match over every step, read top to bottom.
#[allow(clippy::cognitive_complexity)]
fn carried_out(mut machine: Machine, steps: &[Step], job: &Job) -> Machine {
    let plist = agent_file(Path::new(USER), &job.label);
    for step in steps {
        let at = format!("`{step}` on {machine:?}");
        match step {
            Step::MakeDir(path) => {
                assert_eq!(*path, job.run_dir(), "{at}");
                machine.run_dir = true;
            }
            Step::WriteFile { path, contents } => {
                assert_eq!(*path, plist, "{at}");
                assert!(
                    !machine.loaded,
                    "{at}: launchd would keep the old definition"
                );
                machine.file = if *contents == job.plist() {
                    File::Same
                } else {
                    File::Different
                };
            }
            Step::Bootout { target } => {
                assert_eq!(target, "gui/501/dev.doze.containers", "{at}");
                assert!(
                    machine.loaded,
                    "{at}: bootout of a job that is not loaded fails"
                );
                machine.loaded = false;
            }
            Step::Bootstrap {
                domain,
                plist: file,
            } => {
                assert_eq!((domain.as_str(), file), ("gui/501", &plist), "{at}");
                assert!(!machine.loaded, "{at}: bootstrap of a loaded job fails");
                assert_eq!(
                    machine.file,
                    File::Same,
                    "{at}: the file launchd reads is the one wanted"
                );
                assert!(
                    machine.run_dir,
                    "{at}: launchd does not make the socket's directory"
                );
                machine.loaded = true;
            }
            Step::Link { link, target } => {
                assert_eq!(
                    (link, target.as_str()),
                    (&job.docker_link(), "engine.sock"),
                    "{at}"
                );
                assert!(machine.run_dir, "{at}: no directory to link in");
                assert_eq!(machine.docker_link, Link::Absent, "{at}: the name is taken");
                machine.docker_link = Link::Right;
            }
            Step::Remove(path) if *path == plist => {
                assert_ne!(machine.file, File::Absent, "{at}: nothing to remove");
                assert!(!machine.loaded, "{at}: the job is still loaded");
                machine.file = File::Absent;
            }
            Step::Remove(path) => {
                assert_eq!(*path, job.docker_link(), "{at}");
                assert_ne!(machine.docker_link, Link::Absent, "{at}: nothing to remove");
                machine.docker_link = Link::Absent;
            }
        }
    }
    machine
}

fn kinds(steps: &[Step]) -> Vec<&'static str> {
    steps
        .iter()
        .map(|step| match step {
            Step::MakeDir(_) => "mkdir",
            Step::WriteFile { .. } => "write",
            Step::Bootout { .. } => "bootout",
            Step::Bootstrap { .. } => "bootstrap",
            Step::Link { .. } => "link",
            Step::Remove(_) => "rm",
        })
        .collect()
}

/// The table, by the job's file and whether launchd has it, on a machine whose run directory and Docker link
/// are in place.
#[test]
fn install_by_the_file_and_whether_it_is_loaded() {
    let table: [(File, bool, &[&str]); 6] = [
        (File::Absent, false, &["write", "bootstrap"]),
        (File::Absent, true, &["bootout", "write", "bootstrap"]),
        (File::Same, false, &["bootstrap"]),
        (File::Same, true, &[]),
        (File::Different, false, &["write", "bootstrap"]),
        (File::Different, true, &["bootout", "write", "bootstrap"]),
    ];
    for (file, loaded, expected) in table {
        let machine = Machine {
            file,
            loaded,
            run_dir: true,
            docker_link: Link::Right,
        };
        let steps = install(&job(), UID, Path::new(USER), machine);
        assert_eq!(kinds(&steps), expected, "{machine:?}");
    }
}

/// The same for the run directory and the Docker socket's name, on a machine whose job is in place: they are put
/// right without touching launchd.
#[test]
fn install_by_the_run_directory_and_the_docker_link() {
    let table: [(bool, Link, &[&str]); 4] = [
        (false, Link::Absent, &["mkdir", "link"]),
        (true, Link::Absent, &["link"]),
        (true, Link::Right, &[]),
        (true, Link::Other, &["rm", "link"]),
    ];
    for (run_dir, docker_link, expected) in table {
        let machine = Machine {
            file: File::Same,
            loaded: true,
            run_dir,
            docker_link,
        };
        let steps = install(&job(), UID, Path::new(USER), machine);
        assert_eq!(kinds(&steps), expected, "{machine:?}");
    }
}

#[test]
fn remove_by_the_file_and_whether_it_is_loaded() {
    let table: [(File, bool, Link, &[&str]); 7] = [
        (File::Absent, false, Link::Absent, &[]),
        (File::Absent, true, Link::Absent, &["bootout"]),
        (File::Same, false, Link::Absent, &["rm"]),
        (File::Same, true, Link::Right, &["bootout", "rm", "rm"]),
        (File::Different, false, Link::Right, &["rm", "rm"]),
        (File::Different, true, Link::Absent, &["bootout", "rm"]),
        // A Docker socket that is not our link is somebody else's: left alone.
        (File::Absent, false, Link::Other, &[]),
    ];
    for (file, loaded, docker_link, expected) in table {
        let machine = Machine {
            file,
            loaded,
            run_dir: true,
            docker_link,
        };
        let steps = remove(&job(), UID, Path::new(USER), machine);
        assert_eq!(kinds(&steps), expected, "{machine:?}");
    }
}

/// Every starting state (24): the install plan can be carried out step by step, ends with the job in place, and
/// asked again has nothing to do. Likewise the removal.
#[test]
fn from_every_state_a_plan_carried_out_ends_settled_and_is_then_empty() {
    let (job, user) = (job(), Path::new(USER));
    let all = states();
    assert_eq!(all.len(), 24);
    for start in all {
        let after = carried_out(start, &install(&job, UID, user, start), &job);
        let installed = Machine {
            file: File::Same,
            loaded: true,
            run_dir: true,
            docker_link: Link::Right,
        };
        assert_eq!(after, installed, "installed from {start:?}");
        assert_eq!(
            install(&job, UID, user, after),
            [],
            "install twice from {start:?}"
        );

        let gone = carried_out(start, &remove(&job, UID, user, start), &job);
        assert_eq!(
            (gone.file, gone.loaded),
            (File::Absent, false),
            "removed from {start:?}"
        );
        assert_ne!(
            gone.docker_link,
            Link::Right,
            "our link goes: from {start:?}"
        );
        assert_eq!(
            gone.run_dir, start.run_dir,
            "the run directory is not the removal's"
        );
        assert_eq!(
            remove(&job, UID, user, gone),
            [],
            "remove twice from {start:?}"
        );

        // And one after the other, either way round.
        let back = carried_out(after, &remove(&job, UID, user, after), &job);
        assert_eq!(
            remove(&job, UID, user, back),
            [],
            "install then remove from {start:?}"
        );
        let again = carried_out(gone, &install(&job, UID, user, gone), &job);
        assert_eq!(again, installed, "remove then install from {start:?}");
    }
}

/// A plan reads as the lines a person would type.
#[test]
fn a_plan_reads_as_command_lines() {
    let nothing = Machine {
        file: File::Absent,
        loaded: false,
        run_dir: false,
        docker_link: Link::Absent,
    };
    let lines: Vec<String> = install(&job(), UID, Path::new(USER), nothing)
        .iter()
        .map(ToString::to_string)
        .collect();
    let bytes = job().plist().len();
    assert_eq!(
        lines,
        [
            "mkdir -p /Users/me/.doze/containers/run".to_owned(),
            "ln -s engine.sock /Users/me/.doze/containers/run/docker.sock".to_owned(),
            format!(
                "write /Users/me/Library/LaunchAgents/dev.doze.containers.plist ({bytes} bytes)"
            ),
            "launchctl bootstrap gui/501 /Users/me/Library/LaunchAgents/dev.doze.containers.plist"
                .to_owned(),
        ]
    );
    let everything = Machine {
        file: File::Same,
        loaded: true,
        run_dir: true,
        docker_link: Link::Right,
    };
    let lines: Vec<String> = remove(&job(), UID, Path::new(USER), everything)
        .iter()
        .map(ToString::to_string)
        .collect();
    assert_eq!(
        lines,
        [
            "launchctl bootout gui/501/dev.doze.containers",
            "rm /Users/me/Library/LaunchAgents/dev.doze.containers.plist",
            "rm /Users/me/.doze/containers/run/docker.sock",
        ]
    );
}

/// A test process is not a launchd job: asking for the socket is refused, in words. (Nothing is loaded or
/// changed by asking.)
#[cfg(unix)]
#[test]
fn a_process_launchd_did_not_start_is_told_so() {
    let refused = listeners().unwrap_err();
    assert!(refused.starts_with("--launchd: "), "{refused}");
    if cfg!(target_os = "macos") {
        assert!(refused.contains("must be started by launchd"), "{refused}");
    } else {
        assert!(refused.contains("--inherit"), "{refused}");
    }
}
