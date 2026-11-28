//! A differential test against the real `docker compose`: for every case in `corpus/cases.json`, what this
//! crate loads is compared with what `docker compose config` printed when `oracle/record.py` was last run
//! (the `*.expected.json` files; the Compose version is in `corpus/ORACLE_VERSION.txt`).
#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

mod neutral;

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::path::PathBuf;

use doze_compose::{Error, Options, Project, Source, load, project_environment};
use neutral::ours::Around;
use neutral::{Flat, compare};
use serde_json::Value;

/// Cases where this crate knowingly differs from Compose, each with the reason. See NOTES.md.
const LEFT: &[(&str, &str)] = &[
    (
        "nv_unknown_key",
        "an unknown key is a warning here, by design; Compose's schema refuses it",
    ),
    (
        "p209",
        "an unknown top-level key is a warning here, by design",
    ),
    (
        "nv_timestamp",
        "Compose turns an unquoted date into Go's time format; here it stays as written",
    ),
    (
        "nv_ipam_merge",
        "Compose 5.4 loses address pools when it merges ipam.config; here they merge by subnet",
    ),
    (
        "p034",
        "Compose accepts a fractional mem_limit and silently drops it; here it is an error",
    ),
    ("p035", "the same, for a mem_limit written with an exponent"),
    (
        "p049",
        "Compose accepts a negative duration; here it is an error",
    ),
    (
        "p109",
        "Compose does not check `published` in the long port form; here it must be a port or a range",
    ),
    (
        "p179",
        "oom_score_adj is kept untyped here, so its range is not checked",
    ),
    (
        "p247",
        "Compose keeps a long-form port with a numeric `published` beside its short-form twin",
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

/// Loads a case and brings it to the neutral form, the way `docker compose config` would.
fn ours(case: &Case, keep: &dyn Fn(&str, &str) -> bool) -> Result<Flat, Error> {
    let dotenv = case.files.get(&format!("{}/.env", case.dir));
    let env = project_environment(&case.env, dotenv.map(String::as_str))?;
    let labels: Vec<String> = (0..case.texts.len())
        .map(|i| {
            if i == 0 {
                format!("{}/compose.yaml", case.dir)
            } else {
                format!("{}/compose.{i}.yaml", case.dir)
            }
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
    let project: Project = load(&sources, &options)?
        .project
        .select(&case.profiles, &[])?;
    neutral::ours::project(
        &project,
        &Around {
            env: &env,
            files: &case.files,
            keep,
        },
    )
}

/// Compares one case with its golden result. Gives the report of what differs (empty when nothing does) and
/// the number of fields compared.
fn check(case: &Case, golden: &Value) -> (String, usize) {
    let mut config = golden["config"].clone();
    neutral::theirs::unescape(&mut config);
    let keep = |section: &str, key: &str| config[section].get(key).is_some();
    let got = ours(case, &keep);
    let mut report = String::new();
    let mut fields = 1;
    match (golden["ok"].as_bool().unwrap(), got) {
        (false, Err(_)) => {}
        (false, Ok(_)) => {
            let message = golden["error"].as_str().unwrap().replace('\n', " ");
            writeln!(report, "  compose refuses it ({message}) and we accept it").unwrap();
        }
        (true, Err(e)) => writeln!(report, "  compose accepts it and we refuse it: {e}").unwrap(),
        (true, Ok(ours)) => {
            let (differences, count) = compare(&neutral::theirs::project(&config), &ours);
            fields = count;
            for d in differences {
                writeln!(
                    report,
                    "  {}: compose {:?}, ours {:?}",
                    d.path, d.theirs, d.ours
                )
                .unwrap();
            }
        }
    }
    (report, fields)
}

#[test]
fn every_case_agrees_with_docker_compose() {
    let cases = json("cases.json");
    let mut groups: BTreeMap<String, Value> = BTreeMap::new();
    let (mut failures, mut fields, mut seen, mut left_seen) = (String::new(), 0, 0, Vec::new());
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
        let (report, count) = check(&case, &golden);
        seen += 1;
        fields += count;
        let known = LEFT.iter().any(|(name, _)| *name == case.name);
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
        "{seen} cases, {fields} fields compared, {} known differences",
        left_seen.len()
    );
    assert!(
        failures.is_empty(),
        "differences from docker compose:\n{failures}"
    );
    assert_eq!(
        left_seen.len(),
        LEFT.len(),
        "a case named in LEFT does not exist"
    );
}
