//! What the engine keeps of a person's choices: `settings.json` in the state directory, one file and one struct
//! for all of them. It is read once when the engine opens and written whole (durably) at each change, by
//! `engine.warm` and `engine.configure` alike, each of which changes its own fields and keeps the others.
//!
//! A field that is absent is "not set": the daemon's flag or the engine's own choice is in force. A file an older
//! engine wrote (the warm window alone) reads as it is; what a newer engine wrote and this one does not know is
//! kept and written back.
//!
//! The proxy's address may hold a password (`http://user:pass@proxy:3128`). It is kept here as given (the file is as
//! private as the engine's data directory is) and leaves the engine nowhere else: [`crate::proxy::redact`] is what a view, a
//! log line or an error shows.

use std::collections::BTreeMap;
use std::path::PathBuf;

use doze_containers_proto::control::Proxy;
use doze_containers_proto::{ErrorCode, Fault};
use doze_fs::fs::Fs;
use serde::{Deserialize, Serialize};

use crate::config::Config;

pub mod outbound;
pub mod pool;
pub mod registries;

/// What `settings.json` holds.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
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
    /// The VM's CPUs. Absent: the daemon's flag, or every core.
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
    /// What another version of the engine keeps here: written back as it was read.
    #[serde(flatten)]
    pub other: BTreeMap<String, serde_json::Value>,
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

/// The settings as kept; the defaults when there is no file or it does not read as one.
pub fn load<F: Fs>(fs: &F, config: &Config) -> Settings {
    doze_fs::fs::read_file(fs, &file(config))
        .ok()
        .flatten()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

/// The settings as kept, read without the engine (`--doctor`): the defaults when there are none.
#[must_use]
pub fn read(config: &Config) -> Settings {
    std::fs::read(file(config))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

/// Writes the settings, durably.
///
/// # Errors
/// `host` when the disk refuses: nothing is changed then.
pub fn keep<F: Fs>(fs: &F, config: &Config, settings: &Settings) -> Result<(), Fault> {
    let bytes =
        serde_json::to_vec(settings).map_err(|e| Fault::new(ErrorCode::Internal, e.to_string()))?;
    doze_fs::fs::write_durably(fs, &file(config), &bytes)
        .map_err(|e| Fault::new(ErrorCode::Host, e.to_string()))
}

#[cfg(test)]
mod tests {
    use doze_containers_proto::control::{Proxy, ProxyMode};

    use super::Settings;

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
