//! Every name the recording looked up, asked again of the real server.

use std::collections::{BTreeMap, BTreeSet};

use doze_runspec::net::{Answer, NetPlan, Question, answer};
use serde_json::Value;

use super::drive::Stage;
use super::net_replay::Box;
use super::probe::{self, Lookup};
use super::{Report, strings, text};

/// A lookup reduced to what can be compared, as the oracle reduces the recording's.
fn class(lookup: &Lookup, known: &BTreeSet<String>, names: &BTreeSet<String>) -> String {
    let local = lookup
        .answers
        .iter()
        .any(|a| known.contains(a) || names.contains(a));
    let answers: Vec<&str> = lookup.answers.iter().map(String::as_str).collect();
    match (local, lookup.status.as_str()) {
        (true, _) => format!("here: {}", answers.join(" ")),
        (false, "SERVFAIL") => "failed here".to_owned(),
        (false, "NOERROR") if answers.is_empty() => "nothing, or elsewhere".to_owned(),
        _ => "elsewhere".to_owned(),
    }
}

fn recorded_lookup(value: &Value) -> Lookup {
    Lookup {
        server: text(&value["server"]).to_owned(),
        status: text(&value["status"]).to_owned(),
        answers: strings(&value["answers"]).into_iter().collect(),
        in_order: strings(&value["in_order"]),
    }
}

/// The first search domain busybox nslookup puts after a name with no dot (see the oracle's notes).
fn search_domain(plan: &NetPlan, hostname: &str) -> Option<String> {
    let listed = plan
        .resolv_conf
        .as_deref()
        .unwrap_or("")
        .lines()
        .find_map(|l| l.strip_prefix("search "));
    let own = hostname
        .split_once('.')
        .map(|(_, domain)| domain.to_owned());
    listed
        .and_then(|l| l.split_whitespace().next())
        .map(str::to_owned)
        .or(own)
}

pub(super) fn lookups(
    stage: &Stage<'_>,
    name: &str,
    made: &Box,
    sections: &BTreeMap<String, String>,
    report: &mut Report,
) {
    let scene = stage.scene();
    let recorded = &scene.case["probes"][name];
    let owner = scene.owner(made);
    let plan = scene.plan(owner);
    let known = scene.known_addresses();
    let names: BTreeSet<String> = scene
        .world
        .state
        .endpoints
        .iter()
        .map(|e| format!("{}.{}", e.container_name, e.network))
        .collect();
    let search = search_domain(&plan, &owner.hostname);
    let mut orders: BTreeMap<String, BTreeSet<Vec<String>>> = BTreeMap::new();
    for (key, value) in recorded["lookups"].as_object().unwrap() {
        let (kind, asked) = key.split_once(':').unwrap();
        let docker = recorded_lookup(value);
        let ours = probe::lookup(
            sections
                .get(&format!("dns:{key}"))
                .map_or("", String::as_str),
        );
        let sent = match &search {
            Some(domain) if !asked.contains('.') => format!("{asked}.{domain}"),
            _ => asked.to_owned(),
        };
        let question = match kind.split('#').next().unwrap() {
            "a" => Question::A(sent),
            "aaaa" => Question::Aaaa(sent),
            _ => Question::Ptr(asked.parse().unwrap()),
        };
        let model = plan.dns.as_ref().map(|view| answer(view, &question, 0));
        // A question nobody answered names no server. (A resolver outside, with no way out: the firewall's.)
        let server = if ours.status == "timeout" {
            "nobody answered"
        } else {
            ours.server.as_str()
        };
        report.same(
            &format!("{name}.server[{key}]"),
            docker.server.as_str(),
            server,
        );
        let (was, mut is) = (class(&docker, &known, &names), class(&ours, &known, &names));
        let mut was = was;
        if !was.starts_with("here:") && was != "failed here" {
            // Docker passed it on, or had nothing: what the next server said is not the agent's. Only an
            // empty answer the embedded server gives itself (a name with no address of that family) is.
            if model == Some(Answer::NoData) {
                was = "nothing".to_owned();
                is = if ours.status == "NOERROR" && ours.answers.is_empty() {
                    "nothing".to_owned()
                } else {
                    format!("{is} ({})", ours.status)
                };
            } else {
                was = "elsewhere".to_owned();
                if is == "nothing, or elsewhere" {
                    is = "elsewhere".to_owned();
                }
            }
        }
        report.same(&format!("{name}.lookup[{key}]"), was.as_str(), is.as_str());
        report.lookups += 1;
        if kind.starts_with('a') && kind != "aaaa" && ours.in_order.len() > 1 {
            orders
                .entry(asked.to_owned())
                .or_default()
                .insert(ours.in_order.clone());
        }
    }
    // A shared alias: every address each time (compared above, as sets), in an order that changes.
    for (asked, seen) in orders
        .iter()
        .filter(|(asked, _)| recorded["lookups"][format!("a#2:{asked}")].is_object())
    {
        report.same(
            &format!("{name}.lookup order varies[{asked}]"),
            &true,
            &(seen.len() > 1),
        );
    }
}
