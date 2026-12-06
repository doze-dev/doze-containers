//! Which paths of the host a container may bind. One table, one function.
//!
//! On macOS a bound folder is shared with the VM, so the rule is also what the VM can ever be shown. A source is
//! judged as the host resolves it (every link followed), never as it was written, so a link cannot lead a bind
//! out of the allowed folders.
//!
//! | Host | May be bound | Never |
//! |---|---|---|
//! | macOS | what is under [`MAC_ROOTS`] or under a `--share-root` of the daemon | the engine's own folders (data, run, logs) and anything inside them |
//! | Linux | any path, as with Docker there (the engine is root's) | the same |
//!
//! A folder that HOLDS one of the engine's folders may be bound (`-v $HOME:/h` works, as with Docker Desktop
//! and Colima): the rule keeps a container from being pointed at the engine's state, it does not hide it from
//! someone who binds their whole home.

use std::path::{Path, PathBuf};

use doze_containers_proto::{ErrorCode, Fault};

use crate::config::Config;

/// The folders of a Mac whose contents may be bound: as people write them, and as macOS resolves them. Docker
/// Desktop's defaults without `/private` (which is also `/etc` and `/var`). OWNER TO CONFIRM (7 Dec): to change
/// what may be shared, change this table.
pub(crate) const MAC_ROOTS: &[(&str, &str)] = &[
    ("/Users", "/Users"),
    ("/Volumes", "/Volumes"),
    ("/tmp", "/private/tmp"),
    ("/var/folders", "/private/var/folders"),
];

/// Folders of a person's home that macOS asks the person about before a program may read them (and the
/// removable and network volumes, all of `/Volumes`). The engine's own looks at a bound tree (the count behind
/// the slow-folder warning, the poll for file events) pass over them, so that the daemon never raises a
/// privacy prompt of its own: binding one already raises the VM helper's, and a read waits for the answer.
const ASKED_FOR: [&str; 7] = [
    "Desktop",
    "Documents",
    "Downloads",
    "Library",
    "Movies",
    "Music",
    "Pictures",
];

/// Whether macOS may ask the person before a program reads `path`: it is, or is in, one of [`ASKED_FOR`] of a
/// home under `/Users`, or it is on a volume under `/Volumes`.
pub(crate) fn asked_for(path: &Path) -> bool {
    let mut parts = path.components().skip(1).map(|c| c.as_os_str());
    match (parts.next(), parts.next(), parts.next()) {
        (Some(top), Some(_), _) if top == "Volumes" => true,
        (Some(top), Some(_), Some(folder)) if top == "Users" => {
            ASKED_FOR.iter().any(|name| folder == *name)
        }
        _ => false,
    }
}

fn refused(text: String) -> Fault {
    Fault::new(
        ErrorCode::Invalid,
        format!("invalid mount config for type \"bind\": {text}"),
    )
}

/// Whether `source`, as the host resolves it, may be bound; `asked` is the path as it was written, for the words.
///
/// # Errors
/// `invalid`, naming the path, the rule and, where there is one, the flag that allows it.
pub(crate) fn check(config: &Config, asked: &str, source: &Path) -> Result<(), Fault> {
    let named = if Path::new(asked) == source {
        asked.to_owned()
    } else {
        format!("{asked} (which is {})", source.display())
    };
    if let Some(own) = own_dirs(config).into_iter().find(|d| source.starts_with(d)) {
        return Err(refused(format!(
            "{named} is in the engine's own folder {}, which is never bound into a container",
            own.display()
        )));
    }
    if config.hosted {
        return Ok(());
    }
    let allowed = MAC_ROOTS
        .iter()
        .any(|(_, resolved)| source.starts_with(resolved))
        || config.share_roots.iter().any(|r| source.starts_with(r));
    if allowed {
        return Ok(());
    }
    let mut roots: Vec<String> = MAC_ROOTS
        .iter()
        .map(|(shown, _)| (*shown).to_owned())
        .collect();
    roots.extend(config.share_roots.iter().map(|r| r.display().to_string()));
    // The folder to add for it: a file's own folder, else the path itself (there or not).
    let folder = match source.parent() {
        Some(parent) if source.is_file() => parent,
        _ => source,
    };
    Err(refused(format!(
        "{named} is not under a folder this engine shares with containers ({}); to allow it, start the engine with --share-root {}",
        roots.join(", "),
        folder.display()
    )))
}

/// The engine's own folders, as the host resolves them.
fn own_dirs(config: &Config) -> Vec<PathBuf> {
    [&config.data, &config.run]
        .into_iter()
        .chain(&config.own_dirs)
        .map(|dir| std::fs::canonicalize(dir).unwrap_or_else(|_| dir.clone()))
        .collect()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn mac() -> Config {
        let mut config = Config::new(
            Path::new("/Users/me/.doze/containers/data"),
            Path::new("/Users/me/.doze/containers/run"),
            Path::new("/assets"),
        );
        config.own_dirs = vec![PathBuf::from("/Users/me/.doze/containers/logs")];
        config
    }

    fn says(config: &Config, asked: &str, resolved: &str) -> String {
        check(config, asked, Path::new(resolved)).map_or_else(|f| f.message, |()| "ok".to_owned())
    }

    /// The whole rule on macOS, row by row.
    #[test]
    fn the_table_on_macos() {
        let config = mac();
        for fine in [
            "/Users/me/src/app",
            "/Users/me",
            "/Users",
            "/Users/Shared/data",
            "/Volumes/External/work",
            "/private/tmp/build",
            "/private/var/folders/0m/x/T/tmp.1",
            // A folder that holds the engine's own is the user's to bind.
            "/Users/me/.doze",
        ] {
            assert_eq!(says(&config, fine, fine), "ok", "{fine}");
        }
        for (asked, resolved) in [
            ("/", "/"),
            ("/etc", "/private/etc"),
            ("/etc/hosts", "/private/etc/hosts"),
            ("/var/db", "/private/var/db"),
            ("/private", "/private"),
            ("/System/Library", "/System/Library"),
            ("/usr/local/bin", "/usr/local/bin"),
            ("/Library/Keychains", "/Library/Keychains"),
            ("/opt/homebrew", "/opt/homebrew"),
            ("/proc", "/proc"),
            // A name that only begins like a root.
            ("/Users2/x", "/Users2/x"),
            // A link under an allowed folder that leads out of it is judged by where it leads.
            ("/Users/me/link-to-etc", "/private/etc"),
            ("/Volumes/Macintosh HD", "/"),
        ] {
            let said = says(&config, asked, resolved);
            assert!(
                said.contains("is not under a folder this engine shares with containers (/Users, /Volumes, /tmp, /var/folders)"),
                "{asked}: {said}"
            );
            assert!(
                said.contains(asked) && said.contains("--share-root"),
                "{said}"
            );
        }
    }

    #[test]
    fn the_engines_own_folders_are_never_bound_on_either_host() {
        for config in [mac(), {
            let mut linux = Config::hosted(
                Path::new("/var/lib/doze-containers"),
                Path::new("/run/doze-containers"),
                Path::new("/assets"),
            );
            linux.own_dirs = Vec::new();
            linux
        }] {
            let data = config.data.display().to_string();
            for inside in [
                data.clone(),
                format!("{data}/vm/data.img"),
                config.run.join("docker.sock.d").display().to_string(),
            ] {
                let said = says(&config, &inside, &inside);
                assert!(
                    said.contains("is in the engine's own folder"),
                    "{inside}: {said}"
                );
                assert!(!said.contains("--share-root"), "no flag opens it: {said}");
            }
        }
        let said = says(
            &mac(),
            "/Users/me/.doze/containers/logs/engine.log",
            "/Users/me/.doze/containers/logs/engine.log",
        );
        assert!(
            said.contains("is in the engine's own folder /Users/me/.doze/containers/logs"),
            "{said}"
        );
    }

    #[test]
    fn a_linux_host_binds_any_other_path_as_docker_does_there() {
        let config = Config::hosted(
            Path::new("/var/lib/doze-containers"),
            Path::new("/run/doze-containers"),
            Path::new("/a"),
        );
        for fine in [
            "/",
            "/etc/localtime",
            "/proc",
            "/sys",
            "/var/lib",
            "/home/me/src",
            "/var/lib/doze-containers-other",
        ] {
            assert_eq!(says(&config, fine, fine), "ok", "{fine}");
        }
    }

    #[test]
    fn a_share_root_of_the_daemon_adds_a_folder_and_is_named_in_the_refusal() {
        let mut config = mac();
        config.share_roots = vec![PathBuf::from("/opt/work")];
        assert_eq!(says(&config, "/opt/work/app", "/opt/work/app"), "ok");
        let said = says(&config, "/opt/other", "/opt/other");
        assert!(
            said.contains("(/Users, /Volumes, /tmp, /var/folders, /opt/work)"),
            "{said}"
        );
        // The engine's own folders stay shut whatever is added.
        config.share_roots.push(PathBuf::from("/Users/me/.doze"));
        let own = "/Users/me/.doze/containers/data/state";
        assert!(says(&config, own, own).contains("engine's own folder"));
    }

    #[test]
    fn the_folders_macos_asks_about_are_known_and_a_project_folder_is_not_one() {
        for asked in [
            "/Users/me/Desktop",
            "/Users/me/Documents/work/app",
            "/Users/me/Downloads",
            "/Users/me/Library/Mobile Documents",
            "/Users/other/Pictures/x",
            "/Volumes/USB",
            "/Volumes/Share/project",
        ] {
            assert!(asked_for(Path::new(asked)), "{asked}");
        }
        for free in [
            "/Users/me",
            "/Users/me/Code/app",
            "/Users/me/Code/Documents",
            "/Users/me/.config",
            "/Users",
            "/Volumes",
            "/private/tmp/Documents",
            "/home/me/Documents",
        ] {
            assert!(!asked_for(Path::new(free)), "{free}");
        }
    }

    #[test]
    fn a_source_reached_through_a_link_is_named_both_ways() {
        let said = says(&mac(), "/Users/me/etc", "/private/etc");
        assert!(
            said.contains("/Users/me/etc (which is /private/etc) is not under"),
            "{said}"
        );
        assert!(said.ends_with("--share-root /private/etc"), "{said}");
    }
}
