//! Nothing a person can type makes the loader, the interpolator or the short-syntax parsers panic.
#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

use std::collections::BTreeMap;

use doze_compose::{
    ByteSize, NoFiles, Options, Source, interpolate, load, normalize_project_name, parse_dotenv,
    parse_duration, parse_int, parse_port, parse_volume, paths, shell_split,
};
use proptest::prelude::*;

fn try_load(text: &str, env: &BTreeMap<String, String>, files: &BTreeMap<String, String>) {
    let sources = [Source {
        label: "/p/compose.yaml",
        text,
    }];
    let options = Options {
        project_dir: "/p",
        project_name: None,
        env,
        files,
    };
    if let Ok(loaded) = load(&sources, &options) {
        let _ = loaded.project.start_order();
        if let Ok(selected) = loaded.project.select(&["*".to_owned()], &[]) {
            let _ = selected.start_order();
        }
        let _ = serde_json::to_string(&loaded.project).unwrap();
    }
}

const KEYS: &[&str] = &[
    "image",
    "build",
    "command",
    "entrypoint",
    "environment",
    "env_file",
    "ports",
    "expose",
    "volumes",
    "tmpfs",
    "depends_on",
    "healthcheck",
    "deploy",
    "profiles",
    "networks",
    "labels",
    "ulimits",
    "extra_hosts",
    "secrets",
    "configs",
    "logging",
    "devices",
    "develop",
    "extends",
    "mem_limit",
    "stop_grace_period",
    "dns",
    "sysctls",
    "links",
    "network_mode",
    "test",
    "interval",
    "resources",
];

const VALUES: &[&str] = &[
    "x",
    "[a, b]",
    "{a: b}",
    "\"80:80\"",
    "[\"80:80\", \"1-3:4\", \"[::1]:1:1\"]",
    "[./a:/b:ro, c:/d, /e]",
    "${V:-d}",
    "$V",
    "${V:?no}",
    "${",
    "1m30s",
    "512m",
    "-1",
    "true",
    "null",
    "~",
    "[]",
    "{}",
    "[{target: 80}]",
    "{a: {condition: service_healthy}}",
    "[a]",
    "a",
    "{file: other.yaml, service: a}",
    "!reset []",
    "!override {a: b}",
    "[CMD, a]",
    "'it''s'",
    "\"a\\\"b\"",
    "{driver: x, options: {a: 1}}",
    "{resources: {reservations: {devices: [{count: all, capabilities: [gpu]}]}}}",
    "service:a",
    "0440",
];

/// Text that looks like a Compose file often enough to get past the first checks.
fn compose_like() -> impl Strategy<Value = String> {
    let key = prop::sample::select(KEYS.to_vec());
    let value = prop::sample::select(VALUES.to_vec());
    let line = (key, value).prop_map(|(k, v)| format!("    {k}: {v}\n"));
    let service = prop::collection::vec(line, 0..8).prop_map(|lines| lines.concat());
    prop::collection::vec(service, 0..4).prop_map(|services| {
        let mut text = String::from("services:\n");
        for (i, body) in services.iter().enumerate() {
            text.push_str(&format!("  {}:\n    image: i\n{body}", ["a", "b", "c", "d"][i]));
        }
        text.push_str("networks: {a: {}}\nvolumes: {c: {}}\nsecrets: {a: {file: f}}\nconfigs: {a: {content: c}}\n");
        text
    })
}

proptest! {
    #[test]
    fn any_text_as_a_compose_file(text in "\\PC{0,400}") {
        try_load(&text, &BTreeMap::new(), &BTreeMap::new());
    }

    #[test]
    fn yaml_like_text_as_a_compose_file(text in "[a-z:\\- \\n\\[\\]{}&*!<$\"'#|>,0-9]{0,300}") {
        try_load(&text, &BTreeMap::new(), &BTreeMap::new());
    }

    #[test]
    fn any_bytes_as_text_as_a_compose_file(bytes in proptest::collection::vec(any::<u8>(), 0..600)) {
        try_load(&String::from_utf8_lossy(&bytes), &BTreeMap::new(), &BTreeMap::new());
    }

    #[test]
    fn compose_shaped_text(text in compose_like(), other in compose_like(), set in any::<bool>()) {
        let mut env = BTreeMap::new();
        if set {
            env.insert("V".to_owned(), "8080:80".to_owned());
        }
        let mut files = BTreeMap::new();
        files.insert("/p/other.yaml".to_owned(), other.clone());
        try_load(&text, &env, &files);
        // And as two files merged.
        let sources = [Source { label: "/p/a.yaml", text: &text }, Source { label: "/p/b.yaml", text: &other }];
        let _ = load(&sources, &Options { project_dir: "/p", project_name: None, env: &env, files: &NoFiles });
    }

    #[test]
    fn any_text_through_the_interpolator(text in "\\PC{0,200}", value in proptest::option::of("\\PC{0,20}")) {
        let lookup = |_: &str| value.clone();
        let _ = interpolate(&text, &lookup, &mut Vec::new());
    }

    #[test]
    fn dollar_heavy_text_through_the_interpolator(text in "[${}:?+\\-A-Za-z_0-9 \\n]{0,120}") {
        let lookup = |name: &str| name.len().is_multiple_of(2).then(|| "${X}".to_owned());
        if let Ok(out) = interpolate(&text, &lookup, &mut Vec::new()) {
            // Text with no dollar sign comes back as it went in.
            if !text.contains('$') {
                prop_assert_eq!(out, text);
            }
        }
    }

    #[test]
    fn any_text_through_the_dotenv_reader(text in "\\PC{0,300}", lines in "([A-Z_]{1,5}[=: ]{0,2}[\"'$a-z{}# \\\\]{0,12}\\n){0,8}") {
        let _ = parse_dotenv(&text, &|_| None);
        let _ = parse_dotenv(&lines, &|name| Some(name.to_lowercase()));
    }

    #[test]
    fn any_text_through_the_short_syntax_parsers(text in "\\PC{0,120}") {
        let _ = parse_port(&text);
        let _ = parse_volume(&text);
        let _ = shell_split(&text);
        let _ = text.parse::<ByteSize>();
        let _ = parse_duration(&text);
        let _ = parse_int(&text);
        let _ = normalize_project_name(&text);
        let _ = paths::clean(&text);
        let _ = paths::resolve_path("/base", &text, Some("/home/x"));
        let _ = paths::parent(&text);
        let _ = paths::base_name(&text);
    }

    #[test]
    fn port_like_text(text in "[0-9:\\-/\\[\\]a-z.]{0,40}") {
        if let Ok(ports) = parse_port(&text) {
            prop_assert!(!ports.is_empty());
            for port in ports {
                prop_assert!(matches!(port.protocol.as_str(), "tcp" | "udp" | "sctp"));
            }
        }
    }

    #[test]
    fn volume_like_text(text in "[a-zA-Z./~:,\\\\]{0,40}") {
        if let Ok(short) = parse_volume(&text) {
            prop_assert!(!short.mount.target.is_empty());
        }
    }

    #[test]
    fn sizes_and_durations(text in "[0-9.]{0,6}[a-zA-Z ]{0,4}[0-9]{0,3}[a-z]{0,2}") {
        let _ = text.parse::<ByteSize>();
        let _ = parse_duration(&text);
    }

    #[test]
    fn a_cleaned_path_is_stable(text in "[a-z./]{0,40}") {
        let once = paths::clean(&text);
        prop_assert_eq!(paths::clean(&once), once);
    }
}
