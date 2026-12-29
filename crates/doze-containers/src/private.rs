//! The engine's own folders are open to the account the engine runs as, and to nobody else: the data (records with
//! their environments, volumes, containers' logs), the daemon's log and, on a Mac, the run directory.
//!
//! The folder at the top is what keeps other accounts out; the modes of the files in it do not matter then, so a file
//! that a later version adds is private without anybody remembering it. The folders are made here ([`make`]) and an
//! existing one is closed here ([`close`]), once, as the daemon starts ([`settle`]): one look at each folder, whatever
//! is in it, and nothing that runs notices.
//!
//! What is not the engine's stays as it is: a folder reached by a link, one of another account, and one that holds
//! something the engine did not put there (`--data` may name any folder). In such a folder the engine's own folders are
//! closed one by one. Access that a person gave by an access control list on a Mac stays, for a mode does not touch it.
//!
//! On Linux the run directory stays open to look into: the group that may use the engine reaches the socket through it.

use std::io;
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::Path;

use rustix::fs::{Mode, OFlags};

use crate::config::Config;

/// What the engine keeps in DATA: folders, which are closed one by one when DATA itself has to stay as it is.
pub const DATA_FOLDERS: [&str; 6] = ["host", "layers", "logs", "state", "store", "vm"];
/// Where the daemon and `dzc-test doctor` try, on Linux, whether the kernel mounts a layer: empty but for that moment.
pub const PROBE: &str = "probe";
pub const DOCTORS_PROBE: &str = "probe-doctor";
/// The files in DATA.
const DATA_FILES: [&str; 2] = [crate::dataformat::FILE, ".FORMAT.new"];
/// What the engine, its helper and `dzc` keep in RUN.
const RUN_NAMES: [&str; 15] = [
    "agent",
    "agent.log",
    "binds",
    "console.log",
    "daemon.lock",
    "daemon.log",
    "docker.sock",
    "doctor.json",
    "engine.sock",
    "host.json",
    "vm-size.json",
    "vmm.lock",
    "vmm.log",
    "vmm.sock",
    "vsock.sock",
];

/// What became of a folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Closed {
    /// Nobody else could open it.
    Already,
    /// Others could; now they cannot.
    Now,
    /// It is not the engine's to change; why.
    Left(String),
}

/// Makes `dir`, and what is missing above it, open to this account only. What is there already keeps its mode.
///
/// # Errors
/// The disk refuses.
pub fn make(dir: &Path) -> io::Result<()> {
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
}

/// Takes `dir` away from every other account, if everything in it has one of `names`.
///
/// # Errors
/// It cannot be looked into, or the disk refuses.
pub fn close(dir: &Path, names: &dyn Fn(&str) -> bool) -> io::Result<Closed> {
    let open = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    if dir.is_symlink() {
        return Ok(Closed::Left("it is a link".to_owned()));
    }
    // What is looked at is what is changed, whatever takes its name meanwhile.
    let held = std::fs::File::from(rustix::fs::open(dir, open, Mode::empty())?);
    let meta = held.metadata()?;
    if meta.mode() & 0o077 == 0 {
        return Ok(Closed::Already);
    }
    if meta.uid() != rustix::process::geteuid().as_raw() {
        return Ok(Closed::Left("it is another account's".to_owned()));
    }
    for entry in std::fs::read_dir(dir)? {
        let name = entry?.file_name();
        let name = name.to_string_lossy();
        // The Finder leaves one in every folder it shows.
        if name != ".DS_Store" && !names(&name) {
            return Ok(Closed::Left(format!("{name} in it is not the engine's")));
        }
    }
    rustix::fs::fchmod(&held, Mode::from_raw_mode((meta.mode() & 0o700) as _))?;
    Ok(Closed::Now)
}

/// Makes and closes the engine's folders, as its daemon starts. What could not be closed is said to `say`, a line each;
/// the engine starts all the same.
///
/// # Errors
/// A folder is missing and cannot be made.
pub fn settle(config: &Config, say: &dyn Fn(String)) -> io::Result<()> {
    make(&config.data)?;
    let data = |name: &str| {
        DATA_FOLDERS.contains(&name)
            || DATA_FILES.contains(&name)
            || [PROBE, DOCTORS_PROBE].contains(&name)
    };
    if !told(&config.data, close(&config.data, &data), say) {
        for name in DATA_FOLDERS {
            let folder = config.data.join(name);
            // Made here, so that it is closed from its first moment. `host` is Linux's.
            if name != "host" || config.hosted {
                make(&folder)?;
            }
            if folder.exists() {
                told(&folder, close(&folder, &|_| true), say);
            }
        }
    }
    if config.hosted {
        std::fs::create_dir_all(&config.run)?;
    } else {
        make(&config.run)?;
        let run = |name: &str| RUN_NAMES.contains(&name);
        told(&config.run, close(&config.run, &run), say);
    }
    Ok(())
}

/// Closes the folder of the daemon's log, made if it is missing. Only the one under Doze's home is the engine's: a log
/// that `--log` puts elsewhere is in a folder of somebody's.
///
/// # Errors
/// It is missing and cannot be made.
pub fn settle_log(log: &Path, say: &dyn Fn(String)) -> io::Result<()> {
    let Some(dir) = log.parent() else {
        return Ok(());
    };
    make(dir)?;
    let name = log.file_name().unwrap_or_default().to_string_lossy();
    let ours =
        |n: &str| n == name || *Path::new(n) == crate::daemonlog::previous(Path::new(&*name));
    told(dir, close(dir, &ours), say);
    Ok(())
}

/// Whether nobody else can open the folder now; says why not, and what to do about it.
fn told(dir: &Path, closed: io::Result<Closed>, say: &dyn Fn(String)) -> bool {
    let why = match closed {
        Ok(Closed::Already) => return true,
        Ok(Closed::Now) => {
            say(format!(
                "{} is now open to this account only; other accounts could read it",
                dir.display()
            ));
            return true;
        }
        Ok(Closed::Left(why)) => why,
        Err(e) => e.to_string(),
    };
    say(format!(
        "{} is left as it is ({why}): other accounts of this computer may be able to read it",
        dir.display()
    ));
    false
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use std::cell::RefCell;
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("dz-private-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::canonicalize(d).unwrap()
    }

    fn mode(at: &Path) -> u32 {
        std::fs::metadata(at).unwrap().permissions().mode() & 0o7777
    }

    fn open_to_all(at: &Path) {
        std::fs::create_dir_all(at).unwrap();
        std::fs::set_permissions(at, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn config(home: &Path) -> Config {
        Config::new(&home.join("data"), &home.join("run"), &home.join("assets"))
    }

    fn settled(config: &Config) -> Vec<String> {
        let said = RefCell::new(Vec::new());
        settle(config, &|line| said.borrow_mut().push(line)).unwrap();
        said.into_inner()
    }

    #[test]
    fn new_folders_are_private_with_what_was_missing_above_them() {
        let top = dir("new");
        std::fs::set_permissions(&top, std::fs::Permissions::from_mode(0o755)).unwrap();
        let home = top.join("home").join("containers");
        assert_eq!(settled(&config(&home)), Vec::<String>::new());
        settle_log(&home.join("logs").join("engine.log"), &|_| {}).unwrap();
        for d in ["", "data", "run", "logs"] {
            assert_eq!(mode(&home.join(d)), 0o700, "{d}");
        }
        assert_eq!(mode(&top.join("home")), 0o700);
        assert_eq!(mode(&top), 0o755, "what was there keeps its mode");
        std::fs::remove_dir_all(top).unwrap();
    }

    #[test]
    fn an_older_engines_folders_are_closed_once_and_then_only_looked_at() {
        let home = dir("old");
        let config = config(&home);
        for name in DATA_FOLDERS {
            open_to_all(&config.data.join(name));
        }
        std::fs::write(config.data.join("FORMAT"), "1\n").unwrap();
        std::fs::write(config.data.join(".DS_Store"), "").unwrap();
        open_to_all(&config.data);
        open_to_all(&config.run);
        for name in RUN_NAMES {
            std::fs::write(config.run.join(name), "").unwrap();
        }
        assert_eq!(settled(&config).len(), 2);
        assert_eq!((mode(&config.data), mode(&config.run)), (0o700, 0o700));
        assert_eq!(settled(&config), Vec::<String>::new());
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn a_folder_with_something_of_the_persons_stays_and_the_engines_in_it_are_closed() {
        let home = dir("shared");
        let config = config(&home);
        open_to_all(&config.data.join("thesis"));
        open_to_all(&config.data.join("state"));
        open_to_all(&config.data);
        open_to_all(&config.run);
        std::fs::write(config.run.join("notes.txt"), "").unwrap();
        let said = settled(&config);
        assert!(
            said.iter()
                .any(|l| l.contains("thesis in it is not the engine's")),
            "{said:?}"
        );
        assert_eq!((mode(&config.data), mode(&config.run)), (0o755, 0o755));
        assert_eq!(mode(&config.data.join("thesis")), 0o755);
        for name in ["layers", "logs", "state", "store", "vm"] {
            assert_eq!(mode(&config.data.join(name)), 0o700, "{name}");
        }
        assert!(!config.data.join("host").exists());
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn a_link_is_not_followed_and_what_it_leads_to_keeps_its_mode() {
        let home = dir("link");
        let elsewhere = home.join("elsewhere");
        open_to_all(&elsewhere);
        std::os::unix::fs::symlink(&elsewhere, home.join("run")).unwrap();
        let said = settled(&config(&home));
        assert!(said.iter().any(|l| l.contains("it is a link")), "{said:?}");
        assert_eq!(mode(&elsewhere), 0o755);
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn a_linux_engines_run_directory_lets_its_group_reach_the_socket() {
        let home = dir("hosted");
        let mut config = config(&home);
        config.hosted = true;
        open_to_all(&config.run);
        // As a Linux engine leaves its data.
        for name in ["", "host", "state", "probe", "probe-doctor"] {
            open_to_all(&config.data.join(name));
        }
        assert_eq!(settled(&config).len(), 1, "the data folder alone");
        assert_eq!((mode(&config.data), mode(&config.run)), (0o700, 0o755));
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn a_log_beside_other_files_leaves_the_folder_alone() {
        let home = dir("log");
        let logs = home.join("logs");
        open_to_all(&logs);
        std::fs::write(logs.join("engine.log.1"), "").unwrap();
        settle_log(&logs.join("engine.log"), &|_| {}).unwrap();
        assert_eq!(mode(&logs), 0o700);
        open_to_all(&logs);
        std::fs::write(logs.join("mine.log"), "").unwrap();
        settle_log(&logs.join("engine.log"), &|_| {}).unwrap();
        assert_eq!(mode(&logs), 0o755);
        std::fs::remove_dir_all(home).unwrap();
    }
}
