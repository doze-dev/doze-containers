//! A differential test against the real `docker compose`: for every case in `corpus/cases.json`, what this
//! crate loads is compared with what `docker compose config` printed when `oracle/record.py` was last run
//! (the `*.expected.json` files; the Compose version is in `corpus/ORACLE_VERSION.txt`).
#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

mod neutral;

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::path::PathBuf;

use doze_compose::{Error, Options, Project, Source, Warning, load, project_environment_reporting};
use neutral::ours::Around;
use neutral::reasons::Reason;
use neutral::{Flat, compare, reasons};
use serde_json::Value;

/// Cases where this crate knowingly differs from Compose, each with the reason. See NOTES.md.
const LEFT: &[(&str, &str)] = &[
    (
        "nv_unknown_key",
        "an unknown key is a warning here, by the owner's decision of 2026-11-28",
    ),
    ("p209", "an unknown top-level key: the same decision"),
    (
        "p512",
        "an unknown key inside blkio_config: the same decision",
    ),
    (
        "p643",
        "an unknown key inside credential_spec: the same decision",
    ),
    (
        "nv_ipam_merge",
        "Compose 5.4 loses address pools when it merges ipam.config; here they merge by subnet",
    ),
    (
        "p472",
        "a container port above 65535 does not exist; `config` lets it through, here it is an error",
    ),
];

/// Cases both sides refuse, for reasons that read differently. Each was looked at; the note says why it stays.
const REASONS_LEFT: &[(&str, &str)] = &[
    (
        "p095",
        "Compose's schema says the ulimit 'must be a integer or mapping'; the mapping lacks `hard`",
    ),
    (
        "p132",
        "Compose's schema says the mount 'must be a string'; the mapping lacks `type`",
    ),
    (
        "p541",
        "Compose's schema says cpu_count 'must be a string'; the number is negative",
    ),
    (
        "p940",
        "Compose reports blkio_config.weight 'abc' as a wrong type; here a string of digits would do",
    ),
    (
        "p164",
        "the same conflict; Compose names the path `services.scale`, which is not a place in the file",
    ),
    (
        "p165",
        "the same conflict; Compose names the path `services.deploy.replicas`",
    ),
    (
        "p183",
        "a secret with `content`: Compose calls it an unknown key, here it is named for what it is",
    ),
    (
        "p200",
        "a service name with bad characters: Compose's schema reports it as an unknown key",
    ),
    ("p211", "a volume name with bad characters: the same"),
    (
        "p823",
        "a provider without `type`: Compose reports the other key as unknown first",
    ),
    (
        "p241",
        "`.inf`: refused here when the YAML is read, by Compose when it validates",
    ),
];

fn corpus(name: &str) -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/corpus")
        .join(name);
    fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn json(name: &str) -> Value {
    serde_json::from_str(&corpus(name)).unwrap()
}

fn text_map(v: &Value) -> BTreeMap<String, String> {
    let entries = v.as_object().into_iter().flatten();
    entries
        .map(|(k, v)| (k.clone(), v.as_str().unwrap().to_owned()))
        .collect()
}

/// A case as this crate sees it: the same files, environment and directory the recorder gave Compose.
struct Case {
    name: String,
    dir: String,
    texts: Vec<String>,
    files: BTreeMap<String, String>,
    env: BTreeMap<String, String>,
    profiles: Vec<String>,
    project_name: Option<String>,
}

fn read_case(case: &Value) -> Case {
    let dir = case["dir"].as_str().unwrap_or("/proj").to_owned();
    let texts = match case["text"].as_str() {
        Some(text) => vec![text.to_owned()],
        None => case["files"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| corpus(f.as_str().unwrap()))
            .collect(),
    };
    let mut files = BTreeMap::new();
    for (rel, text) in text_map(&case["extra"]) {
        let text = text.strip_prefix('@').map_or(text.clone(), corpus);
        files.insert(format!("{dir}/{rel}"), text);
    }
    let mut env = text_map(&case["env"]);
    env.insert("HOME".to_owned(), "/home/dev".to_owned());
    env.insert("PATH".to_owned(), "/usr/bin:/bin".to_owned());
    let profiles = case["profiles"].as_array().into_iter().flatten();
    Case {
        name: case["name"].as_str().unwrap().to_owned(),
        texts,
        env,
        profiles: profiles.map(|p| p.as_str().unwrap().to_owned()).collect(),
        project_name: case["project_name"].as_str().map(str::to_owned),
        files,
        dir,
    }
}

/// A case as this crate loads it: the neutral form and what was warned about.
struct Ours {
    flat: Flat,
    warnings: Vec<Warning>,
}

/// Loads a case and brings it to the neutral form, the way `docker compose config` would.
fn ours(case: &Case, keep: &dyn Fn(&str, &str) -> bool, engine: &Value) -> Result<Ours, Error> {
    let dotenv = case.files.get(&format!("{}/.env", case.dir));
    let (env, mut warnings) = project_environment_reporting(&case.env, dotenv.map(String::as_str))?;
    let labels: Vec<String> = (0..case.texts.len())
        .map(|i| match i {
            0 => format!("{}/compose.yaml", case.dir),
            _ => format!("{}/compose.{i}.yaml", case.dir),
        })
        .collect();
    let sources: Vec<Source<'_>> = case
        .texts
        .iter()
        .zip(&labels)
        .map(|(text, label)| Source { label, text })
        .collect();
    let options = Options {
        project_dir: &case.dir,
        project_name: case.project_name.as_deref(),
        env: &env,
        files: &case.files,
    };
    let loaded = load(&sources, &options)?;
    let project: Project = loaded.project.select(&case.profiles, &[])?;
    let around = Around {
        env: &env,
        files: &case.files,
        keep,
    };
    let mut flat = neutral::ours::project(&project, &around)?;
    neutral::engine::ours(&project, &around, engine, &mut flat)?;
    warnings.extend(loaded.warnings);
    Ok(Ours { flat, warnings })
}

/// What one case showed: the report of what differs (empty when nothing does), the number of fields
/// compared, and whether both sides refused the case (then the reasons were compared).
struct Outcome {
    report: String,
    fields: usize,
    both_refused: bool,
}

/// Compares one case with its golden result.
fn check(case: &Case, golden: &Value) -> Outcome {
    let mut config = golden["config"].clone();
    neutral::theirs::unescape(&mut config);
    let keep = |section: &str, key: &str| config[section].get(key).is_some();
    let got = ours(case, &keep, &golden["engine"]);
    let mut out = Outcome {
        report: String::new(),
        fields: 1,
        both_refused: false,
    };
    let their_error = golden["error"]
        .as_str()
        .unwrap_or_default()
        .replace('\n', " ");
    match (golden["ok"].as_bool().unwrap(), got) {
        (false, Err(e)) => {
            out.both_refused = true;
            compare_reasons(&their_error, &e, &mut out.report);
        }
        (false, Ok(_)) => {
            writeln!(
                out.report,
                "  compose refuses it ({their_error}) and we accept it"
            )
            .unwrap();
        }
        (true, Err(e)) => {
            writeln!(out.report, "  compose accepts it and we refuse it: {e}").unwrap()
        }
        (true, Ok(ours)) => {
            let mut theirs = neutral::theirs::project(&config);
            neutral::engine::theirs(&golden["engine"], &mut theirs);
            let (differences, count) = compare(&theirs, &ours.flat);
            out.fields = count;
            for d in differences {
                writeln!(
                    out.report,
                    "  {}: compose {:?}, ours {:?}",
                    d.path, d.theirs, d.ours
                )
                .unwrap();
            }
            compare_warnings(golden, &ours.warnings, &mut out);
        }
    }
    out
}

/// Both sides refuse: is it for the same kind of reason, at the same place?
fn compare_reasons(their_error: &str, our_error: &Error, report: &mut String) {
    let theirs = reasons::theirs(their_error);
    let ours = reasons::ours(our_error);
    let same_place = match (&theirs.path, &ours.path) {
        (Some(t), Some(o)) => reasons::same_path(t, o),
        _ => true,
    };
    let vague = theirs.type_or_value && matches!(ours.reason, Reason::Type | Reason::Value);
    if (theirs.reason != ours.reason && !vague) || !same_place {
        writeln!(
            report,
            "  refused for different reasons: compose {theirs:?} ({their_error})"
        )
        .unwrap();
        writeln!(
            report,
            "                                 ours    {ours:?} ({our_error})"
        )
        .unwrap();
    }
}

/// Both sides accept: did they warn about the same things?
fn compare_warnings(golden: &Value, ours: &[Warning], out: &mut Outcome) {
    let messages: Vec<String> = golden["warnings"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| m.as_str().map(str::to_owned))
        .collect();
    let (theirs, ours) = (
        reasons::their_warnings(&messages),
        reasons::our_warnings(ours),
    );
    out.fields += theirs.len().max(ours.len());
    if theirs != ours {
        writeln!(out.report, "  warnings: compose {theirs:?}, ours {ours:?}").unwrap();
    }
}

#[test]
fn every_case_agrees_with_docker_compose() {
    let cases = json("cases.json");
    let mut groups: BTreeMap<String, Value> = BTreeMap::new();
    let (mut failures, mut fields, mut seen, mut left_seen) = (String::new(), 0, 0, Vec::new());
    let mut refused = 0;
    for entry in cases.as_array().unwrap() {
        let case = read_case(entry);
        let golden = match entry["group"].as_str() {
            Some(group) => {
                let all = groups
                    .entry(group.to_owned())
                    .or_insert_with(|| json(&format!("{group}.expected.json")));
                all[&case.name].clone()
            }
            None => json(&format!("{}.expected.json", case.name)),
        };
        let Outcome {
            report,
            fields: count,
            both_refused,
        } = check(&case, &golden);
        seen += 1;
        fields += count;
        refused += usize::from(both_refused);
        let known = LEFT
            .iter()
            .chain(REASONS_LEFT)
            .any(|(name, _)| *name == case.name);
        if known {
            left_seen.push(case.name.clone());
        }
        if known == report.is_empty() {
            let what = if known {
                "  is listed as a known difference but now agrees\n"
            } else {
                &report
            };
            let shown = entry["text"]
                .as_str()
                .unwrap_or("")
                .trim()
                .replace('\n', " / ");
            write!(failures, "{} {shown}\n{what}", case.name).unwrap();
        }
    }
    println!(
        "{seen} cases, {fields} fields compared, {refused} refused by both (reasons compared), {} known differences",
        left_seen.len()
    );
    assert!(
        failures.is_empty(),
        "differences from docker compose:\n{failures}"
    );
    assert_eq!(
        left_seen.len(),
        LEFT.len() + REASONS_LEFT.len(),
        "a case named in LEFT does not exist"
    );
}
