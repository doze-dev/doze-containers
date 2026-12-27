//! The daemon on a real disk: nothing of what it keeps can be reached by another account, in a home that is new and in one
//! an older engine left open to read. (With a virtual machine, images, containers and a build: `tools/private/prove.ts`.)
#![cfg(target_os = "macos")]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// A home in /tmp (a socket's path has to fit), and the daemon that runs in it.
struct Home {
    dir: PathBuf,
    daemon: Option<Child>,
}

impl Home {
    fn new(name: &str) -> Self {
        let dir = PathBuf::from(format!("/tmp/dzpriv-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("shared")).unwrap();
        std::fs::write(dir.join("shared/names-off"), "").unwrap();
        set(&dir, 0o755);
        Self { dir, daemon: None }
    }

    fn at(&self, name: &str) -> PathBuf {
        self.dir.join("containers").join(name)
    }

    /// Starts the daemon and waits until it serves.
    fn start(&mut self) {
        let daemon = Command::new(env!("CARGO_BIN_EXE_doze-containerd"))
            .arg("--home")
            .arg(&self.dir)
            .args(["--no-names", "--idle-exit-secs", "never"])
            .arg("--run")
            .arg(self.at("run"))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        self.daemon = Some(daemon);
        let until = Instant::now() + Duration::from_secs(20);
        while std::os::unix::net::UnixStream::connect(self.at("run/engine.sock")).is_err() {
            assert!(
                Instant::now() < until,
                "the daemon did not serve: {}",
                self.log()
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Ends the daemon this test started.
    fn stop(&mut self) {
        if let Some(mut daemon) = self.daemon.take() {
            let _ = daemon.kill();
            let _ = daemon.wait();
        }
    }

    fn log(&self) -> String {
        std::fs::read_to_string(self.at("logs/engine.log")).unwrap_or_default()
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        self.stop();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn set(path: &Path, mode: u32) {
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}

/// Whatever under `top` another account can reach by its modes: open itself, below folders that let others pass.
fn reachable(top: &Path) -> Vec<String> {
    let (mut found, mut look) = (Vec::new(), vec![top.to_path_buf()]);
    while let Some(path) = look.pop() {
        let meta = std::fs::symlink_metadata(&path).unwrap();
        let open = meta.permissions().mode() & 0o077;
        if meta.is_symlink() || open == 0 {
            continue;
        }
        found.push(path.strip_prefix(top).unwrap().display().to_string());
        if meta.is_dir() {
            let entries = std::fs::read_dir(&path).unwrap();
            look.extend(entries.map(|e| e.unwrap().path()));
        }
    }
    found.sort();
    found
}

#[test]
fn a_new_engine_keeps_everything_to_itself() {
    let mut home = Home::new("new");
    home.start();
    let served = reachable(&home.dir.join("containers"));
    home.stop();
    assert_eq!(served, Vec::<String>::new());
    assert!(
        home.at("data/state").is_dir(),
        "it is where the engine keeps it"
    );
}

/// As an older engine left it: every folder 0755, every file 0644. One start closes it, says so once, and changes nothing
/// else; the next one has nothing to do.
#[test]
fn an_engine_that_was_open_to_read_is_closed_when_it_starts() {
    let mut home = Home::new("old");
    home.start();
    home.stop();
    for folder in ["", "data", "data/state", "run", "logs"] {
        set(&home.at(folder), 0o755);
    }
    let record = home.at("data/state/FORMER");
    std::fs::write(&record, "x").unwrap();
    set(&record, 0o644);
    home.start();
    let served = reachable(&home.dir.join("containers"));
    home.stop();
    assert_eq!(served, [""], "only the folder that holds them");
    assert_eq!(
        std::fs::metadata(&record).unwrap().permissions().mode() & 0o777,
        0o644,
        "one look at each folder, no walk"
    );
    let said = |log: &str| log.matches("is now open to this account only").count();
    assert_eq!(said(&home.log()), 3, "{}", home.log());
    home.start();
    home.stop();
    assert_eq!(said(&home.log()), 3, "nothing to do: {}", home.log());
}
