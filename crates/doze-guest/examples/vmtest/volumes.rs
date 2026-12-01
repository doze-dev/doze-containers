//! The data disk: volumes, copy-up against real Docker, power cuts, and what the disk gives back to the host.
//!
//! `vmtest volumes` makes its own data disk image (`guest-boot/mkdata.sh`: real mke2fs in a container, until
//! doze-ext4 exists), boots with it attached read-write, and kills the VM's process where a power cut is wanted.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use doze_containers_proto::ErrorCode;
use doze_containers_proto::guest::{Answer, Op, VolumeListing};
use doze_runspec::{ContainerRequest, Mount};

use crate::pgvolume::{postgres_keeps_its_data, power_cut_mid_transaction};
use crate::scenarios::Tally;
use crate::{Image, Vm, repo, shell};

fn guest_boot() -> PathBuf {
    repo().join("spikes/e0-containers/guest-boot")
}

/// A new, empty data disk image, and what to tell the harness about it.
pub(crate) fn data_disk(name: &str, size: &str) -> (PathBuf, String) {
    let image = repo().join(format!(
        "target-guest/vm/data-{name}-{}.img",
        std::process::id()
    ));
    let made = Command::new(guest_boot().join("mkdata.sh"))
        .arg(&image)
        .arg(size)
        .output()
        .unwrap();
    assert!(
        made.status.success(),
        "mkdata.sh: {}",
        String::from_utf8_lossy(&made.stderr)
    );
    let disk = format!("rw:doze-data={}", image.display());
    (image, disk)
}

/// kB the image file really takes on the host.
fn allocated_kb(image: &Path) -> u64 {
    let du = Command::new("du").arg("-k").arg(image).output().unwrap();
    String::from_utf8_lossy(&du.stdout)
        .split_whitespace()
        .next()
        .unwrap()
        .parse()
        .unwrap()
}

pub(crate) fn fsck(image: &Path) -> (bool, String) {
    let out = Command::new(guest_boot().join("mkdata.sh"))
        .arg("--fsck")
        .arg(image)
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    if !out.status.success() {
        println!("{text}{}", String::from_utf8_lossy(&out.stderr));
    }
    (
        out.status.success(),
        text.lines().last().unwrap_or_default().to_owned(),
    )
}

pub(crate) fn volume(name: &str, target: &str) -> Mount {
    Mount::Volume {
        name: Some(name.into()),
        target: target.into(),
        read_only: false,
        nocopy: false,
        subpath: None,
    }
}

pub(crate) fn volumes(vm: &mut Vm, sizes: bool) -> (Vec<VolumeListing>, u64, u64) {
    match vm.call(Op::VolumeList { sizes }) {
        Ok(Answer::Volumes {
            volumes,
            disk_bytes,
            disk_free_bytes,
        }) => (volumes, disk_bytes, disk_free_bytes),
        other => panic!("{other:?}"),
    }
}

thread_local! {
    /// The scenario's data disk: its image file and the harness argument for it.
    pub(crate) static DISK: std::cell::RefCell<Option<(PathBuf, String)>> = const { std::cell::RefCell::new(None) };
}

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
fn copy_up_as_docker_does(vm: &mut Vm, images: &[Image], t: &mut Tally) {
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

fn sharing_and_escapes(vm: &mut Vm, alpine: &Image, t: &mut Tally) {
    let with = |mounts: Vec<Mount>, script: &str| ContainerRequest {
        mounts,
        ..shell(script)
    };
    vm.prepare("sh-a", alpine);
    vm.prepare("sh-b", alpine);
    let plan = vm.spec(
        "sh-a",
        alpine,
        &with(
            vec![volume("shared", "/v")],
            "while [ ! -f /v/from-b ]; do sleep 0.02; done; cat /v/from-b",
        ),
    );
    let a = vm.start("sh-a", plan).unwrap();
    let plan = vm.spec(
        "sh-b",
        alpine,
        &with(
            vec![volume("shared", "/elsewhere")],
            "echo hello-from-b > /elsewhere/from-b",
        ),
    );
    let b = vm.start("sh-b", plan).unwrap();
    vm.client.wait_exit(&b).unwrap();
    vm.client.wait_exit(&a).unwrap();
    t.check(
        "two containers share one volume",
        vm.client.stdout(&a) == "hello-from-b\n",
        vm.client.stdout(&a),
    );
    vm.release("sh-a");
    vm.release("sh-b");
    let read_only = Mount::Volume {
        name: Some("shared".into()),
        target: "/v".into(),
        read_only: true,
        nocopy: false,
        subpath: None,
    };
    let (_, out, _) = vm.run(
        "sh-ro",
        alpine,
        &with(vec![read_only], "(echo no > /v/x) 2>&1; cat /v/from-b"),
    );
    t.check(
        "a read-only mount refuses writes",
        out.contains("Read-only file system") && out.ends_with("hello-from-b\n"),
        &out,
    );

    // A symlink in the volume that points out of it, and a subpath through it.
    vm.run("sh-evil", alpine, &with(vec![volume("shared", "/v")], "mkdir -p /v/real && echo inside > /v/real/file && ln -s / /v/root && ln -s ../../../../../../etc /v/climb"));
    let sub = |subpath: &str| Mount::Volume {
        name: Some("shared".into()),
        target: "/v".into(),
        read_only: false,
        nocopy: true,
        subpath: Some(subpath.into()),
    };
    let (_, out, _) = vm.run("sh-sub", alpine, &with(vec![sub("real")], "cat /v/file"));
    let mut contained = out == "inside\n";
    for escape in ["root", "climb", "root/doze-guest", "climb/passwd"] {
        vm.prepare("sh-esc", alpine);
        let plan = vm.spec(
            "sh-esc",
            alpine,
            &with(vec![sub(escape)], "ls -A /v | tr '\\n' ' '"),
        );
        // Refused, or resolved to a directory inside the volume: never the guest's own / or /etc.
        if let Ok(stdio) = vm.start("sh-esc", plan) {
            vm.client.wait_exit(&stdio).unwrap();
            let seen = vm.client.stdout(&stdio);
            contained &=
                !seen.contains("doze-guest") && !seen.contains("passwd") && !seen.contains("proc");
        }
        vm.release("sh-esc");
    }
    t.check(
        "a subpath through a symlink that points out of the volume stays inside it",
        contained,
        &out,
    );
    for name in ["../escape", "a/b", "..", ".hidden", "_made-up"] {
        let fault = vm
            .call(Op::VolumeCreate {
                name: name.into(),
                uid: 0,
                gid: 0,
                mode: 0o755,
                anonymous: false,
            })
            .unwrap_err();
        contained &= fault.code == ErrorCode::Invalid;
    }
    t.check(
        "a volume name that tries to leave its directory is refused",
        contained,
        (),
    );
}

/// Waits up to 30 s for the image on the host to give back most of a gigabyte held at `full` kB; gives what it
/// holds then and the seconds it took.
fn given_back(image_file: &Path, full: u64) -> (u64, f64) {
    let began = Instant::now();
    let mut after = allocated_kb(image_file);
    while after + 900_000 > full && began.elapsed() < Duration::from_secs(30) {
        std::thread::sleep(Duration::from_millis(250));
        after = allocated_kb(image_file);
    }
    (after, began.elapsed().as_secs_f64())
}

/// Whether deleted data goes back to the host: a gigabyte written, then removed, measured with `du` on the Mac.
/// The disk is not mounted with `discard`: the agent trims once the deletes settle (`doze_guest::trims`).
fn discard(vm: &mut Vm, alpine: &Image, image_file: &Path, t: &mut Tally) {
    let with = |script: &str| ContainerRequest {
        mounts: vec![volume("space", "/v")],
        ..shell(script)
    };
    let gigabyte = "dd if=/dev/urandom of=/v/gigabyte bs=1M count=1024 2>/dev/null; sync";
    let empty = allocated_kb(image_file);
    vm.run("d-write", alpine, &with(gigabyte));
    let full = allocated_kb(image_file);
    vm.run("d-delete", alpine, &with("rm /v/gigabyte; sync"));
    let (after, secs) = given_back(image_file, full);
    println!(
        "    the image on the host: {empty} kB before, {full} kB with 1 GiB written, {after} kB {secs:.1} s after it was deleted"
    );
    t.check(
        "1 GiB written shows on the host, and deleting it gives the blocks back",
        full > empty + 1_000_000 && after + 900_000 < full,
        (empty, full, after),
    );
    // No `sync` after the delete: the blocks are held by a journal transaction not committed yet, and the trim
    // must commit it first or pass them over.
    vm.run("d-write2", alpine, &with(gigabyte));
    let full = allocated_kb(image_file);
    vm.run("d-delete2", alpine, &with("rm /v/gigabyte"));
    let (after, secs) = given_back(image_file, full);
    println!("    deleted without a sync: {full} kB -> {after} kB in {secs:.1} s");
    t.check(
        "a gigabyte deleted without a sync is given back too",
        after + 900_000 < full,
        (full, after),
    );
    // A volume removed whole.
    vm.run("d-write3", alpine, &with(gigabyte));
    let full = allocated_kb(image_file);
    vm.call(Op::VolumeRemove {
        name: "space".into(),
    })
    .unwrap();
    let (after, secs) = given_back(image_file, full);
    println!("    a volume holding 1 GiB removed: {full} kB -> {after} kB in {secs:.1} s");
    t.check(
        "removing a volume that holds a gigabyte gives the blocks back",
        after + 900_000 < full,
        (full, after),
    );
}

fn layer_persists(vm: &mut Vm, alpine: &Image, t: &mut Tally) {
    vm.prepare("keeps", alpine);
    let plan = vm.spec("keeps", alpine, &shell("echo written-once > /kept"));
    let first = vm.start("keeps", plan).unwrap();
    vm.client.wait_exit(&first).unwrap();
    let plan = vm.spec("keeps", alpine, &shell("cat /kept; grep -c ' / / .* - overlay ' /proc/self/mountinfo; df -T / | tail -1 | tr -s ' ' | cut -d' ' -f2"));
    let second = vm.start("keeps", plan).unwrap();
    vm.client.wait_exit(&second).unwrap();
    t.check(
        "the writable layer is on the data disk and survives a stop and a start",
        vm.client.stdout(&second).starts_with("written-once\n1\n"),
        vm.client.stdout(&second),
    );
}

/// A boot, a little writing, a clean stop, and e2fsck: the smallest check that the disk is left clean.
pub(crate) fn clean_stop(images: &[Image]) {
    let [alpine, ..] = images else { panic!() };
    let disk = data_disk("clean", "8G");
    let mut vm = Vm::boot_with(&[alpine], 512, std::slice::from_ref(&disk.1));
    let with = ContainerRequest {
        mounts: vec![volume("v", "/v")],
        ..shell("echo data > /v/file; echo layer > /file")
    };
    vm.run("c", alpine, &with);
    vm.prepare("left-prepared", alpine);
    let plan = vm.spec(
        "left-running",
        alpine,
        &shell("while :; do date > /tick; sleep 0.01; done"),
    );
    vm.prepare("left-running", alpine);
    vm.start("left-running", plan).unwrap();
    std::thread::sleep(Duration::from_millis(200));
    vm.shutdown();
    let (clean, summary) = fsck(&disk.0);
    println!("e2fsck -fn after a clean stop with a container still running: {summary}");
    assert!(clean, "the data disk was not left clean");
    // And what was written before the stop is there after it.
    let mut vm = Vm::boot_with(&[alpine], 512, std::slice::from_ref(&disk.1));
    let again = ContainerRequest {
        mounts: vec![volume("v", "/v")],
        ..shell("cat /v/file")
    };
    let (_, out, _) = vm.run("c2", alpine, &again);
    assert_eq!(out, "data\n");
    vm.shutdown();
    let _ = std::fs::remove_file(&disk.0);
}

pub(crate) fn run(images: &[Image]) {
    let [alpine, _, postgres] = images else {
        panic!()
    };
    let all: Vec<&Image> = images.iter().collect();
    let disk = data_disk("volumes", "64G");
    DISK.with(|d| *d.borrow_mut() = Some(disk.clone()));
    println!(
        "volumes and the data disk (a 64 GiB sparse image, {} kB on the host when new)",
        allocated_kb(&disk.0)
    );
    let mut t = Tally::new();
    let mut vm = Vm::boot_with(&all, 1024, std::slice::from_ref(&disk.1));
    println!(
        "    ready {:?} after VM start, first boot on this disk",
        vm.ready_after()
    );
    t.check(
        "the agent found and mounted the data disk",
        vm.capabilities.features.iter().any(|f| f == "data-disk"),
        &vm.capabilities.features,
    );
    postgres_keeps_its_data(&mut vm, postgres, &mut t);
    copy_up_as_docker_does(&mut vm, images, &mut t);
    sharing_and_escapes(&mut vm, alpine, &mut t);
    crate::diskfull::anonymous_as_docker(&mut vm, alpine, postgres, &mut t);
    layer_persists(&mut vm, alpine, &mut t);
    discard(&mut vm, alpine, &disk.0, &mut t);
    power_cut_mid_transaction(vm, postgres, &mut t);
    // The cut also caught container "keeps" prepared and "pg3" running; a new agent is told of "keeps" again.
    let mut vm = Vm::boot_with(&all, 1024, std::slice::from_ref(&disk.1));
    println!(
        "    ready {:?} after VM start, a later boot on the same disk",
        vm.ready_after()
    );
    vm.prepare("keeps", alpine);
    let plan = vm.spec("keeps", alpine, &shell("cat /kept"));
    let again = vm.start("keeps", plan).unwrap();
    vm.client.wait_exit(&again).unwrap();
    t.check(
        "the writable layer survives a power cut and a new agent",
        vm.client.stdout(&again) == "written-once\n",
        vm.client.stdout(&again),
    );
    vm.release("keeps");
    let listed = volumes(&mut vm, false).0;
    t.check(
        "the volumes are all still there",
        ["cu-alpine", "cu-node", "cu-postgres", "pgdata", "shared"]
            .iter()
            .all(|name| listed.iter().any(|v| v.name == *name)),
        &listed,
    );
    vm.shutdown();
    let (clean, summary) = fsck(&disk.0);
    println!("    e2fsck -fn after the power cut, the replay and a clean stop: {summary}");
    t.check("e2fsck -fn finds the file system clean", clean, &summary);
    if clean {
        let _ = std::fs::remove_file(&disk.0);
    }
    t.finish();
}
