//! Copy-up against real Docker: what a new volume holds, compared entry for entry with what Docker 29 put in
//! one for the same image and path.

use std::path::PathBuf;
use std::process::Command;
use std::time::Instant;

use doze_runspec::{ContainerRequest, Mount};

use super::{guest_boot, volume};
use crate::scenarios::Tally;
use crate::{Image, Vm, repo, shell};

/// What is in a volume, by the same script Docker's reference was made with.
pub(crate) fn manifest(vm: &mut Vm, alpine: &Image, name: &str) -> String {
    let script = std::fs::read_to_string(guest_boot().join("copyup-manifest.sh")).unwrap();
    let read_only = Mount::Volume {
        name: Some(name.into()),
        target: "/v".into(),
        read_only: true,
        nocopy: true,
        subpath: None,
    };
    let (exit, out, err) = vm.run(
        "lister",
        alpine,
        &ContainerRequest {
            mounts: vec![read_only],
            ..shell(&script)
        },
    );
    assert_eq!(exit.code, 0, "{err}");
    out
}

/// A manifest without what differs by design: when the three files Docker mounts over were made.
pub(crate) fn comparable(manifest: &str) -> Vec<String> {
    let made_at_start = ["./hostname|", "./hosts|", "./resolv.conf|", "./mtab|"];
    let line = |l: &str| match made_at_start.iter().any(|name| l.starts_with(name)) {
        true => l.rsplit_once('|').map_or(l, |(rest, _)| rest).to_owned(),
        false => l.to_owned(),
    };
    manifest.lines().map(line).collect()
}

/// Where Docker's reference manifests are; recorded from the local engine the first time they are wanted.
pub(crate) fn reference() -> PathBuf {
    let reference = repo().join("target-guest/vm/copyup");
    if !reference.join("ENGINE").exists() {
        let recorded = Command::new(guest_boot().join("record-copyup.sh"))
            .arg(&reference)
            .status()
            .unwrap();
        assert!(
            recorded.success(),
            "record-copyup.sh needs the Docker engine"
        );
    }
    reference
}

/// Copy-up, compared with what Docker 29 put in a new volume for the same image and path.
pub(super) fn copy_up_as_docker_does(vm: &mut Vm, images: &[Image], t: &mut Tally) {
    let reference = reference();
    let engine = std::fs::read_to_string(reference.join("ENGINE")).unwrap();
    let [alpine, node, postgres] = images else {
        panic!()
    };
    for (name, image, path) in [
        ("postgres", postgres, "/var/lib/postgresql/data"),
        ("node", node, "/usr/local/lib/node_modules"),
        ("alpine", alpine, "/etc"),
    ] {
        let volume_name = format!("cu-{name}");
        let fill = ContainerRequest {
            entrypoint: Some(vec!["true".into()]),
            command: Some(vec![]),
            mounts: vec![volume(&volume_name, path)],
            ..ContainerRequest::default()
        };
        let began = Instant::now();
        let (exit, _, err) = vm.run(&format!("fill-{name}"), image, &fill);
        let took = began.elapsed();
        assert_eq!(exit.code, 0, "{err}");
        let ours = comparable(&manifest(vm, alpine, &volume_name));
        let dockers = comparable(
            &std::fs::read_to_string(reference.join(format!("{name}.manifest"))).unwrap(),
        );
        let differing: Vec<(&String, &String)> = ours
            .iter()
            .zip(&dockers)
            .filter(|(a, b)| a != b)
            .take(5)
            .collect();
        println!(
            "    {name} {path}: {} lines, filled in {took:?} ({})",
            ours.len(),
            engine.trim()
        );
        t.check(
            &format!("copy-up of {name}'s {path} is what Docker's is, entry for entry"),
            ours == dockers,
            (ours.len(), dockers.len(), differing),
        );
    }
    // What is there is never touched: the same volume under another image's path keeps its content.
    let before = manifest(vm, alpine, "cu-node");
    let other = ContainerRequest {
        entrypoint: Some(vec!["true".into()]),
        command: Some(vec![]),
        mounts: vec![volume("cu-node", "/etc")],
        ..ContainerRequest::default()
    };
    vm.run("refill", alpine, &other);
    let after = manifest(vm, alpine, "cu-node");
    let kept = comparable(&before)
        .iter()
        .filter(|l| !l.contains("hostname") && !l.contains("hosts") && !l.contains("resolv.conf"))
        .count();
    t.check(
        "a volume with content is not filled again",
        after.lines().count() >= kept
            && after.contains("./npm|dir|")
            && !after.contains("./alpine-release"),
        (),
    );
}
