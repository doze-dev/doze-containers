//! What the engine keeps of a person's choices: `settings.json` in the state directory, one file and one struct
//! for all of them. It is read once when the engine opens and written whole (durably) at each change, by
//! `engine.warm` and `engine.configure` alike, each of which changes its own fields and keeps the others.
//!
//! A field that is absent is "not set": the daemon's flag or the engine's own choice is in force. A file an older
//! engine wrote (the warm window alone) reads as it is; what a newer engine wrote and this one does not know is
//! kept and written back.
//!
//! The proxy's address may hold a password (`http://user:pass@proxy:3128`). It is kept here as given, in a file
//! its owner alone can read (mode 0600: made so, and a file an earlier engine left open is closed when it is
//! read). It leaves the engine on the wire to the proxy and, when containers are given the proxy, in the
//! environment of the processes started in them; it is written nowhere else (a container's record keeps the
//! variables' names alone): [`crate::proxy::redact`] is what a view, a log line or an error shows.
//!
//! A file that does not read is never just written over: one that parses badly is kept beside it first, and
//! while the file cannot be read at all (an I/O error, not its absence) no change is written ([`keep`]), since
//! the engine then holds its own choices and not the person's. Each field is read on its own: one that is not what it
//! should be (a number where a list goes, a proxy mode this engine does not know) is not set, and the rest stand.
//! Whenever anything was not read, the file as it was is kept beside it as `settings.json.unreadable` (as
//! private), and the daemon's log names what was passed over, never its value.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use doze_containers_proto::control::Proxy;
use doze_containers_proto::{ErrorCode, Fault};
use doze_fs::fs::{Fs, FsFile};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::config::Config;

pub mod outbound;
pub mod pool;
pub mod registries;

/// What `settings.json` holds. Its `Debug` shows the proxy's addresses without their password: one
/// `{settings:?}` in a log line, or a failed `assert_eq!`, must not print it.
#[derive(Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Settings {
    /// The warm window in seconds; `null` for "always". Absent: the daemon's flag.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "kept"
    )]
    pub warm_secs: Option<Option<u64>>,
    /// The VM's memory ceiling in MiB. Absent: the daemon's flag, or its size for this Mac.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_mb: Option<u32>,
    /// The VM's CPUs. Absent: the daemon's flag, or four fifths of the cores ([`crate::vmsize::auto_cpus`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpus: Option<u32>,
    /// The proxy downloads go through.
    #[serde(default, skip_serializing_if = "is_default")]
    pub proxy: Proxy,
    /// The mirrors of Docker Hub, in order, as `scheme://host[:port]`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mirrors: Vec<String>,
    /// The registries reached without a certificate that checks out, as `host[:port]`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub insecure: Vec<String>,
    /// The range new networks are cut from, as a CIDR. Absent: the engine's own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address_pool: Option<String>,
    /// Whether every flush in the VM waits for the medium of the Mac's drive. Not set: it reaches the drive, and its medium
    /// about half a second later. In force from the VM's next start; nothing on a Linux host.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub full_flush: bool,
    /// What another version of the engine keeps here: written back as it was read.
    #[serde(flatten)]
    pub other: BTreeMap<String, serde_json::Value>,
}

impl std::fmt::Debug for Settings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let shown = |address: &Option<String>| address.as_deref().map(crate::proxy::redact);
        f.debug_struct("Settings")
            .field("warm_secs", &self.warm_secs)
            .field("memory_mb", &self.memory_mb)
            .field("cpus", &self.cpus)
            .field("proxy.mode", &self.proxy.mode)
            .field("proxy.http", &shown(&self.proxy.http))
            .field("proxy.https", &shown(&self.proxy.https))
            .field("proxy.no_proxy", &self.proxy.no_proxy)
            .field("proxy.containers", &self.proxy.containers)
            .field("mirrors", &self.mirrors)
            .field("insecure", &self.insecure)
            .field("address_pool", &self.address_pool)
            .field("full_flush", &self.full_flush)
            .field("other", &self.other.keys())
            .finish()
    }
}

/// A field that is there is kept, `null` included (serde reads a `null` as absent otherwise).
fn kept<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Option<u64>>, D::Error> {
    Option::<u64>::deserialize(d).map(Some)
}

#[allow(clippy::trivially_copy_pass_by_ref)] // WHY: serde's skip_serializing_if passes a reference
fn is_default(proxy: &Proxy) -> bool {
    *proxy == Proxy::default()
}

/// Where the settings are kept.
#[must_use]
pub fn file(config: &Config) -> PathBuf {
    config.state().join("settings.json")
}

/// Where a file that did not read (all of it, or a field of it) is kept as it was.
#[must_use]
pub fn unreadable(config: &Config) -> PathBuf {
    config.state().join("settings.json.unreadable")
}

/// What stands for the whole file in the list of what was not read.
pub const WHOLE: &str = "the whole file";

type Fields = serde_json::Map<String, serde_json::Value>;

/// The field `name` of `from`, taken out of it: `None` when it is not there, is `null`, or is not a `T`, and in
/// the last case `said` (how the log names it) is added to `passed`.
fn field<T: DeserializeOwned>(
    from: &mut Fields,
    name: &str,
    said: &'static str,
    passed: &mut Vec<&'static str>,
) -> Option<T> {
    let value = from.remove(name).filter(|v| !v.is_null())?;
    let read = serde_json::from_value(value).ok();
    if read.is_none() {
        passed.push(said);
    }
    read
}

/// A list of the file, each entry as `checked` keeps it. The file may have been written by hand: an entry
/// that `engine.configure` would refuse (a mirror with a login in it, which would be used and logged) is left
/// out, and `name` is added to `passed`.
fn listed(
    from: &mut Fields,
    name: &'static str,
    passed: &mut Vec<&'static str>,
    checked: impl Fn(&String) -> Option<String>,
) -> Vec<String> {
    let given: Vec<String> = field(from, name, name, passed).unwrap_or_default();
    let kept: Vec<String> = given.iter().filter_map(checked).collect();
    if kept.len() != given.len() {
        passed.push(name);
    }
    kept
}

/// The proxy setting, each of its fields on its own.
fn proxy(from: &mut Fields, passed: &mut Vec<&'static str>) -> Proxy {
    let Some(mut given) = field::<Fields>(from, "proxy", "proxy", passed) else {
        return Proxy::default();
    };
    let given = &mut given;
    Proxy {
        mode: field(given, "mode", "proxy.mode", passed).unwrap_or_default(),
        http: field(given, "http", "proxy.http", passed),
        https: field(given, "https", "proxy.https", passed),
        no_proxy: field(given, "no_proxy", "proxy.no_proxy", passed).unwrap_or_default(),
        containers: field(given, "containers", "proxy.containers", passed).unwrap_or_default(),
    }
}

/// The settings `bytes` hold, and the fields that were there and not read ([`WHOLE`] alone when the bytes are not
/// a JSON object at all). No bytes are no settings.
#[must_use]
pub fn lenient(bytes: &[u8]) -> (Settings, Vec<&'static str>) {
    if bytes.iter().all(u8::is_ascii_whitespace) {
        return (Settings::default(), Vec::new());
    }
    let Ok(serde_json::Value::Object(mut given)) = serde_json::from_slice(bytes) else {
        return (Settings::default(), vec![WHOLE]);
    };
    let mut passed = Vec::new();
    // The warm window's `null` is a value (always), so it is not read through `field`.
    let warm_secs = given.remove("warm_secs").and_then(|v| {
        let read = serde_json::from_value::<Option<u64>>(v).ok();
        if read.is_none() {
            passed.push("warm_secs");
        }
        read
    });
    let settings = Settings {
        warm_secs,
        memory_mb: field(&mut given, "memory_mb", "memory_mb", &mut passed),
        cpus: field(&mut given, "cpus", "cpus", &mut passed),
        proxy: proxy(&mut given, &mut passed),
        mirrors: listed(&mut given, "mirrors", &mut passed, |m| {
            registries::mirror(m).ok()
        }),
        insecure: listed(&mut given, "insecure", &mut passed, |host| {
            registries::insecure(std::slice::from_ref(host)).ok()?.pop()
        }),
        address_pool: field(&mut given, "address_pool", "address_pool", &mut passed),
        full_flush: field(&mut given, "full_flush", "full_flush", &mut passed).unwrap_or_default(),
        other: given.into_iter().collect(),
    };
    (settings, passed)
}

/// The settings as kept; the engine's own choices when there is no file, and for each field that does not read
/// (the module's note): the file as it was is then kept as [`unreadable`], and the log says so.
pub fn load<F: Fs>(fs: &F, config: &Config) -> Settings {
    let path = file(config);
    let bytes = match doze_fs::fs::read_file(fs, &path) {
        Ok(Some(bytes)) => bytes,
        Ok(None) => return Settings::default(),
        Err(e) => {
            log(&format!(
                "cannot be read ({e}): the engine's own choices are in force"
            ));
            return Settings::default();
        }
    };
    // A file an earlier engine made open to others: it may hold a proxy's password.
    let _ = fs.restrict_to_owner(&path);
    let (settings, passed) = lenient(&bytes);
    if !passed.is_empty() {
        let aside = match write_privately(fs, &unreadable(config), &bytes) {
            Ok(()) => "the file as it was is kept as settings.json.unreadable".to_owned(),
            Err(e) => format!("the file as it was could not be kept beside it ({e})"),
        };
        log(&format!(
            "did not read ({}): the engine's own choice is in force for each, and the next change of a \
             setting writes the file without them; {aside}",
            passed.join(", ")
        ));
    }
    settings
}

#[allow(clippy::print_stderr)] // WHY: the daemon's log is its standard error
fn log(what: &str) {
    eprintln!("settings: settings.json {what}");
}

/// The settings as kept, read without the engine (`--doctor`): the defaults when there are none, and for what
/// does not read. Nothing is written.
#[must_use]
pub fn read(config: &Config) -> Settings {
    std::fs::read(file(config))
        .map(|bytes| lenient(&bytes).0)
        .unwrap_or_default()
}

/// `data` as the file at `path`, durably, and readable by its owner alone from the moment it is there: staged in
/// a file made private, flushed, and renamed over `path` (whose own mode, if an earlier engine left it open, goes
/// with it).
fn write_privately<F: Fs>(fs: &F, path: &Path, data: &[u8]) -> std::io::Result<()> {
    let mut staged = path.as_os_str().to_owned();
    staged.push(".tmp");
    let staged = PathBuf::from(staged);
    // One left by a write that was cut short may be open to others: made anew, it is private from the start.
    let _ = fs.remove_file(&staged);
    let write = || {
        let (file, made) = fs.open_or_create_private(&staged)?;
        if !made {
            fs.restrict_to_owner(&staged)?;
        }
        file.set_len(0)?;
        file.write_all_at(data, 0)?;
        file.sync_data()?;
        fs.rename(&staged, path)
    };
    if let Err(e) = write() {
        let _ = fs.remove_file(&staged);
        return Err(e);
    }
    match path.parent() {
        Some(dir) => fs.sync_dir(dir),
        None => Ok(()),
    }
}

/// Writes the settings, durably, in a file its owner alone can read.
///
/// # Errors
/// `host` when the disk refuses, or when the file that is there cannot be read: what the engine holds then is
/// not what the file says, and writing it would lose the person's proxy and mirrors. Nothing is changed.
pub fn keep<F: Fs>(fs: &F, config: &Config, settings: &Settings) -> Result<(), Fault> {
    if let Err(e) = doze_fs::fs::read_file(fs, &file(config)) {
        let message = format!(
            "settings.json cannot be read ({e}), so it is not written over: the setting is not changed"
        );
        return Err(Fault::new(ErrorCode::Host, message));
    }
    let bytes =
        serde_json::to_vec(settings).map_err(|e| Fault::new(ErrorCode::Internal, e.to_string()))?;
    write_privately(fs, &file(config), &bytes)
        .map_err(|e| Fault::new(ErrorCode::Host, e.to_string()))
}

#[cfg(test)]
mod tests {
    use doze_containers_proto::control::{Proxy, ProxyMode};

    use super::{Settings, WHOLE, keep, lenient};

    #[test]
    fn a_proxys_password_is_not_in_what_debug_prints() {
        let settings = Settings {
            proxy: Proxy {
                mode: ProxyMode::Manual,
                http: Some("http://ana:hunter2@proxy.test:3128".into()),
                https: Some("http://ana:hunter2@proxy.test:3128".into()),
                ..Proxy::default()
            },
            ..Settings::default()
        };
        let printed = format!("{settings:?}");
        assert!(!printed.contains("hunter2"), "{printed}");
        assert!(printed.contains("proxy.test"), "{printed}");
    }

    /// A mirror written into the file by hand with a login in it would be used, and its host part logged with
    /// the login: the file's lists go through the same check as `engine.configure`'s.
    #[test]
    fn a_list_entry_that_configure_would_refuse_is_not_taken_from_the_file() {
        let text = br#"{"mirrors":["https://ana:hunter2@mirror.test","HTTPS://Mirror.Test/"],"insecure":["Reg.Test:5000","not a host"]}"#;
        let (read, passed) = lenient(text);
        assert_eq!(read.mirrors, ["https://mirror.test"]);
        assert_eq!(read.insecure, ["reg.test:5000"]);
        assert_eq!(passed, ["mirrors", "insecure"]);
    }

    /// A file that is there and cannot be read (an I/O error) left the engine with its own choices, and the
    /// next change wrote those over the person's proxy and mirrors.
    #[test]
    fn a_file_that_cannot_be_read_is_not_written_over() {
        use doze_fs::fs::Fs;
        use doze_fs::sim::{Failure, Op, SimFs};
        let (fs, config) = (SimFs::new(), crate::testkit::config());
        fs.create_dir_all(&config.state()).unwrap();
        let theirs = Settings {
            mirrors: vec!["https://mirror.test".into()],
            ..Settings::default()
        };
        keep(&fs, &config, &theirs).unwrap();
        let before = fs.contents(&super::file(&config)).unwrap();

        fs.fail(Op::Read, 1, Failure::Io);
        let refused = keep(&fs, &config, &Settings::default()).unwrap_err();
        assert_eq!(refused.code, doze_containers_proto::ErrorCode::Host);
        assert_eq!(fs.contents(&super::file(&config)).unwrap(), before);

        // It reads again: a change is kept.
        keep(&fs, &config, &Settings::default()).unwrap();
        assert_ne!(fs.contents(&super::file(&config)).unwrap(), before);
    }

    #[test]
    fn a_field_that_does_not_read_is_passed_over_and_the_rest_stand() {
        let text = br#"{"warm_secs":60,"memory_mb":"8g","cpus":4,"proxy":{"mode":"pac","http":"http://ana:hunter2@p:3128","no_proxy":".corp","containers":true},"mirrors":["https://mirror.test"],"insecure":{"reg.test":true},"address_pool":null,"later":1}"#;
        let (read, passed) = lenient(text);
        assert_eq!(
            passed,
            ["memory_mb", "proxy.mode", "proxy.no_proxy", "insecure"]
        );
        assert_eq!(
            (read.warm_secs, read.memory_mb, read.cpus),
            (Some(Some(60)), None, Some(4))
        );
        assert_eq!(
            read.proxy,
            Proxy {
                mode: ProxyMode::System,
                http: Some("http://ana:hunter2@p:3128".into()),
                https: None,
                no_proxy: Vec::new(),
                containers: true,
            },
            "a mode this engine does not know is the default one; the address stays"
        );
        assert_eq!(read.mirrors, ["https://mirror.test"]);
        assert!(read.insecure.is_empty() && read.address_pool.is_none());
        assert!(read.other.contains_key("later"));
        // A proxy that is not a set of fields at all is passed over whole.
        let (read, passed) = lenient(br#"{"proxy":"http://p:3128","cpus":2}"#);
        assert_eq!((passed, read.cpus), (vec!["proxy"], Some(2)));
        assert_eq!(read.proxy, Proxy::default());
        assert_eq!(lenient(br#"{"warm_secs":"5m"}"#).1, ["warm_secs"]);
    }

    #[test]
    fn what_reads_leniently_is_what_reads_strictly_and_what_is_no_object_is_not_read() {
        for text in [
            "{}",
            r#"{"warm_secs":null}"#,
            r#"{"warm_secs":300}"#,
            r#"{"warm_secs":60,"memory_mb":8192,"cpus":4,"proxy":{"mode":"off","https":"http://p:3128","no_proxy":[".corp"]},"mirrors":["https://mirror.test"],"insecure":["reg.test:5000"],"address_pool":"10.200.0.0/16","full_flush":true,"later":{"a":1}}"#,
        ] {
            let strict: Settings = serde_json::from_str(text).unwrap();
            assert_eq!(lenient(text.as_bytes()), (strict, Vec::new()), "{text}");
        }
        assert_eq!(lenient(b""), (Settings::default(), Vec::new()));
        assert_eq!(lenient(b" \n"), (Settings::default(), Vec::new()));
        for torn in [&b"{\"warm_secs\":3"[..], b"[1]", b"null", b"\0\0\0"] {
            assert_eq!(lenient(torn), (Settings::default(), vec![WHOLE]));
        }
    }

    #[cfg(unix)]
    #[test]
    fn the_file_is_its_owners_alone_and_one_that_does_not_read_is_kept_beside_it() {
        use std::os::unix::fs::PermissionsExt;

        use doze_fs::fs::RealFs;

        use super::{file, keep, load, unreadable};
        let data = std::env::temp_dir().join(format!("doze-settings-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&data);
        let config = crate::config::Config::new(&data, &data.join("run"), &data.join("assets"));
        std::fs::create_dir_all(config.state()).unwrap();
        let mode =
            |path: &std::path::Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        let open = |path: &std::path::Path, text: &str| {
            std::fs::write(path, text).unwrap();
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o644)).unwrap();
        };
        // Made private.
        let mut settings = Settings::default();
        settings.proxy.http = Some("http://ana:hunter2@p:3128".into());
        keep(&RealFs, &config, &settings).unwrap();
        assert_eq!(mode(&file(&config)), 0o600);
        // One an earlier engine left open, and a staging file left open by a write cut short: closed by the
        // next write, and by reading it.
        open(&file(&config), r#"{"warm_secs":60}"#);
        open(&config.state().join("settings.json.tmp"), "left");
        keep(&RealFs, &config, &settings).unwrap();
        assert_eq!(mode(&file(&config)), 0o600);
        assert!(!config.state().join("settings.json.tmp").exists());
        open(&file(&config), r#"{"warm_secs":60}"#);
        assert_eq!(load(&RealFs, &config).warm_secs, Some(Some(60)));
        assert_eq!(mode(&file(&config)), 0o600);
        assert!(
            !unreadable(&config).exists(),
            "it read: nothing is set aside"
        );
        // One that does not read: the engine's own choices, and the file as it was beside it, as private.
        let torn = r#"{"proxy":{"http":"http://ana:hunter2@p:3128"},"cpus":"#;
        open(&file(&config), torn);
        assert_eq!(load(&RealFs, &config), Settings::default());
        assert_eq!(std::fs::read_to_string(unreadable(&config)).unwrap(), torn);
        assert_eq!(mode(&unreadable(&config)), 0o600);
        assert_eq!(
            std::fs::read_to_string(file(&config)).unwrap(),
            torn,
            "not written over by reading"
        );
        // One field of it: that field alone, and the copy again.
        let part = r#"{"warm_secs":60,"cpus":"four"}"#;
        open(&file(&config), part);
        assert_eq!(load(&RealFs, &config).warm_secs, Some(Some(60)));
        assert_eq!(std::fs::read_to_string(unreadable(&config)).unwrap(), part);
        std::fs::remove_dir_all(&data).unwrap();
    }

    #[test]
    fn the_kept_setting_tells_always_from_unset() {
        let always = serde_json::to_string(&Settings {
            warm_secs: Some(None),
            ..Settings::default()
        })
        .unwrap();
        assert_eq!(always, r#"{"warm_secs":null}"#);
        let read: Settings = serde_json::from_str(&always).unwrap();
        assert_eq!(read.warm_secs, Some(None), "null is always, not unset");
        let unset: Settings = serde_json::from_str("{}").unwrap();
        assert_eq!(unset.warm_secs, None);
        assert_eq!(serde_json::to_string(&unset).unwrap(), "{}");
    }

    #[test]
    fn a_file_with_the_warm_window_alone_reads_and_the_rest_is_unset() {
        let old: Settings = serde_json::from_str(r#"{"warm_secs":300}"#).unwrap();
        assert_eq!(
            old,
            Settings {
                warm_secs: Some(Some(300)),
                ..Settings::default()
            }
        );
    }

    #[test]
    fn every_field_comes_back_and_what_is_not_known_is_kept() {
        let text = r#"{"warm_secs":60,"memory_mb":8192,"cpus":4,"proxy":{"mode":"manual","http":"http://p:3128","no_proxy":[".corp"],"containers":true},"mirrors":["https://mirror.test"],"insecure":["reg.test:5000"],"address_pool":"10.200.0.0/16","later":{"a":1}}"#;
        let read: Settings = serde_json::from_str(text).unwrap();
        assert_eq!(read.memory_mb, Some(8192));
        assert_eq!(read.cpus, Some(4));
        assert_eq!(
            read.proxy,
            Proxy {
                mode: ProxyMode::Manual,
                http: Some("http://p:3128".into()),
                https: None,
                no_proxy: vec![".corp".into()],
                containers: true,
            }
        );
        assert_eq!(read.address_pool.as_deref(), Some("10.200.0.0/16"));
        assert!(read.other.contains_key("later"));
        let again: Settings = serde_json::from_str(&serde_json::to_string(&read).unwrap()).unwrap();
        assert_eq!(again, read);
    }
}
