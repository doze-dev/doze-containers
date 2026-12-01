//! Anonymous volumes as Docker has them (part of `vmtest volumes`), and a data disk that is full (`vmtest
//! disk-full`, on a small data image): another container still starts, the engine is told, and deleting
//! data recovers without a restart.

use std::time::Instant;

use doze_containers_proto::guest::Op;
use doze_runspec::{ContainerRequest, Mount};

use crate::scenarios::{Tally, signal};
use crate::volumes::{data_disk, fsck, volume, volumes};
use crate::{Image, Vm, shell};

fn unnamed(target: &str) -> Mount {
    Mount::Volume {
        name: None,
        target: target.into(),
        read_only: false,
        nocopy: false,
        subpath: None,
    }
}

fn with(mounts: Vec<Mount>, script: &str) -> ContainerRequest {
    ContainerRequest {
        mounts,
        ..shell(script)
    }
}

fn is_drawn(name: &str) -> bool {
    name.len() == 64 && name.bytes().all(|b| b.is_ascii_hexdigit())
}

/// `docker run -v /data`, an image's `VOLUME`, `docker rm`, `docker rm -v`: what the real engine does.
pub(crate) fn anonymous_as_docker(vm: &mut Vm, alpine: &Image, postgres: &Image, t: &mut Tally) {
    let before = volumes(vm, false).0.len();
    vm.prepare("an-a", alpine);
    let plan = vm.spec(
        "an-a",
        alpine,
        &with(vec![unnamed("/data")], "echo precious > /data/f"),
    );
    let a = vm.start("an-a", plan).unwrap();
    vm.client.wait_exit(&a).unwrap();
    let own = vm.client.anonymous_volumes("an-a");
    let listed = volumes(vm, false).0;
    let mine = listed.iter().find(|v| own.contains(&v.name));
    t.check(
        "-v /data: a volume with a 64-hex name, listed as anonymous and in use",
        own.len() == 1
            && mine.is_some_and(|v| is_drawn(&v.name) && v.anonymous && v.used_by == ["an-a"]),
        (&own, &mine),
    );
    let name = own.first().cloned().unwrap_or_default();
    // docker rm: the container goes, the volume stays.
    vm.call(Op::Release {
        container: "an-a".into(),
        volumes: Vec::new(),
    })
    .unwrap();
    let listed = volumes(vm, false).0;
    let kept = listed.iter().find(|v| v.name == name);
    t.check(
        "docker rm: the anonymous volume stays, listed, nobody's",
        kept.is_some_and(|v| v.anonymous && v.used_by.is_empty()),
        kept,
    );
    let (_, out, _) = vm.run(
        "an-rescue",
        alpine,
        &with(vec![volume(&name, "/v")], "cat /v/f"),
    );
    t.check(
        "its data is recovered by mounting it by name",
        out == "precious\n",
        &out,
    );
    // An image's VOLUME: postgres declares /var/lib/postgresql/data, and the copy-up gives it the image's
    // owner and mode, as for a volume with a name.
    vm.prepare("an-pg", postgres);
    let look = "stat -c '%U %a' /var/lib/postgresql/data; grep -c ' /var/lib/postgresql/data ' /proc/self/mountinfo";
    let plan = vm.spec("an-pg", postgres, &shell(look));
    let pg = vm.start("an-pg", plan).unwrap();
    vm.client.wait_exit(&pg).unwrap();
    let own = vm.client.anonymous_volumes("an-pg");
    let listed = volumes(vm, false).0;
    let mine = listed.iter().find(|v| own.contains(&v.name));
    t.check(
        "an image's VOLUME: an anonymous volume, filled as a named one is (owner and mode of the image's)",
        mine.is_some_and(|v| is_drawn(&v.name) && v.anonymous)
            && vm.client.stdout(&pg) == "postgres 1777\n1\n",
        (vm.client.stdout(&pg), &mine),
    );
    // docker rm -v: the container's own anonymous volume goes with it; the other one is not its own.
    let mut asked = own.clone();
    asked.push("pgdata".into());
    vm.call(Op::Release {
        container: "an-pg".into(),
        volumes: asked,
    })
    .unwrap();
    let listed = volumes(vm, false).0;
    t.check(
        "docker rm -v: its anonymous volume is gone; the first one and the named ones are not",
        !listed.iter().any(|v| own.contains(&v.name))
            && listed.iter().any(|v| v.name == name)
            && listed.iter().any(|v| v.name == "pgdata" && !v.anonymous),
        &listed,
    );
    // docker volume prune: the engine names the anonymous ones nobody uses.
    let unused: Vec<String> = listed
        .iter()
        .filter(|v| v.anonymous && v.used_by.is_empty())
        .map(|v| v.name.clone())
        .collect();
    let pruned = vm.call(Op::VolumePrune {
        names: unused.clone(),
    });
    t.check(
        "docker volume prune: the unused anonymous volume is removed like any volume",
        unused == [name.clone()]
            && format!("{pruned:?}").contains(&name)
            && volumes(vm, false).0.len() == before,
        (&unused, &pruned),
    );
}

fn free(vm: &mut Vm) -> u64 {
    volumes(vm, false).2
}

/// Waits for the `disk` event number `seen` (from 0) and gives it.
fn disk_event(vm: &mut Vm, seen: usize) -> Option<(bool, u64)> {
    let waited = vm
        .client
        .until("a disk event", |client| client.disk.len() > seen);
    waited.ok().and_then(|()| vm.client.disk.get(seen).copied())
}

/// What `prepare` and `start` take from the disk, on a disk with room: measured, not guessed.
fn what_a_start_takes(vm: &mut Vm, images: &[Image]) {
    let names = ["alpine", "node:22-slim", "postgres:16"];
    for (image, name) in images.iter().zip(names) {
        let at_rest = free(vm);
        vm.prepare("measure", image);
        let prepared = free(vm);
        let plan = vm.spec("measure", image, &shell("sleep 600"));
        let running = vm.start("measure", plan).unwrap();
        let started = free(vm);
        println!(
            "    {name}: prepare takes {} bytes of the disk, start {} more",
            at_rest.saturating_sub(prepared),
            prepared.saturating_sub(started)
        );
        signal(vm, "measure", 9, true);
        vm.client.wait_exit(&running).unwrap();
        vm.release("measure");
    }
    let alpine = images.first().unwrap();
    vm.call(Op::VolumeCreate {
        name: "measure-v".into(),
        uid: 0,
        gid: 0,
        mode: 0o755,
        anonymous: false,
    })
    .unwrap();
    vm.prepare("measure", alpine);
    let prepared = free(vm);
    let request = ContainerRequest {
        working_dir: Some("/work/dir".into()),
        ..with(vec![volume("measure-v", "/a/new/place")], "sleep 600")
    };
    let plan = vm.spec("measure", alpine, &request);
    let running = vm.start("measure", plan).unwrap();
    println!(
        "    alpine with a volume at /a/new/place and the working directory /work/dir: start takes {} bytes",
        prepared.saturating_sub(free(vm))
    );
    signal(vm, "measure", 9, true);
    vm.client.wait_exit(&running).unwrap();
    vm.release("measure");
    vm.call(Op::VolumeRemove {
        name: "measure-v".into(),
    })
    .unwrap();
}

/// The hog fills its volume with 1 MiB writes, then with 4 KiB ones: with large folios in the page cache (a
/// kernel with TRANSPARENT_HUGEPAGE), ext4 refuses a whole 1 MiB write it cannot reserve room for instead of
/// writing part of it, so the big writes stop with up to a megabyte still free (as on any Linux 6.16+ host).
const HOG: &str = "dd if=/dev/zero of=/v/big bs=1M 2>&1 | grep -c 'No space left'; dd if=/dev/zero of=/v/tail bs=4k 2>/dev/null; echo x > /v/more 2>&1 || echo refused; echo y > /on-the-layer 2>&1 || echo layer-refused; while :; do echo more >> /v/log 2>/dev/null; done";

/// One container fills the disk and goes on trying to write; then everything else is asked to carry on.
#[allow(clippy::too_many_lines)] // WHY: one scripted story, read top to bottom
fn fill_and_carry_on(vm: &mut Vm, images: &[Image], t: &mut Tally) {
    let [alpine, node, _] = images else { panic!() };
    let (_, disk_bytes, free_before) = volumes(vm, false);
    let (full_under, room_from) = doze_guest::diskfull::marks(disk_bytes);
    println!(
        "    the disk: {disk_bytes} bytes, {free_before} free for containers; full under {full_under}, room again from {room_from}"
    );
    vm.prepare("idle", alpine);
    let plan = vm.spec("idle", alpine, &shell("sleep 3600"));
    let idle = vm.start("idle", plan).unwrap();
    // The same start as the ones below, while there is room: what the full disk adds is the difference.
    let roomy = ContainerRequest {
        tmpfs: [("/scratch".to_owned(), String::new())].into(),
        working_dir: Some("/work/dir".into()),
        ..with(vec![volume("while-full", "/a/new/place")], "true")
    };
    for (name, image) in [("roomy-alpine", alpine), ("roomy-node", node)] {
        vm.prepare(name, image);
        let plan = vm.spec(name, image, &roomy);
        let began = Instant::now();
        let stdio = vm.start(name, plan).unwrap();
        println!(
            "    {name} with room: start answered in {:?}",
            began.elapsed()
        );
        vm.client.wait_exit(&stdio).unwrap();
        vm.release(name);
    }
    vm.prepare("hog", alpine);
    let plan = vm.spec("hog", alpine, &with(vec![volume("fill", "/v")], HOG));
    let filling = Instant::now();
    let hog = vm.start("hog", plan).unwrap();
    let refused = vm
        .client
        .wait_output(&hog, |out| out.stdout.ends_with(b"layer-refused\n"));
    println!(
        "    the hog after {:?}: {:?}",
        filling.elapsed(),
        vm.client.stdout(&hog)
    );
    t.check(
        "the container that filled the disk gets ENOSPC, in its volume and in its writable layer",
        refused.is_ok() && vm.client.stdout(&hog) == "1\nrefused\nlayer-refused\n",
        vm.client.stdout(&hog),
    );
    let event = disk_event(vm, 0);
    println!(
        "    event after {:?}: {event:?}; free for containers now {}",
        filling.elapsed(),
        free(vm)
    );
    t.check(
        "the engine is told the disk is full, once",
        event.is_some_and(|(full, free)| full && free < full_under) && vm.client.disk.len() == 1,
        &vm.client.disk,
    );
    // A new container whose mount points are not in the image, while the hog is still writing.
    let request = ContainerRequest {
        tmpfs: [("/scratch".to_owned(), String::new())].into(),
        working_dir: Some("/work/dir".into()),
        ..with(
            vec![volume("while-full", "/a/new/place")],
            "pwd; echo fits > /scratch/f; cat /scratch/f; ls -d /a/new/place; echo z > /on-the-layer 2>&1 || echo layer-refused",
        )
    };
    for (name, image) in [("new-alpine", alpine), ("new-node", node)] {
        vm.prepare(name, image);
        let plan = vm.spec(name, image, &request);
        let began = Instant::now();
        let started = vm.start(name, plan);
        let took = began.elapsed();
        let out = started.as_ref().ok().map(|stdio| {
            let exit = vm.client.wait_exit(stdio).unwrap();
            (exit.code, vm.client.stdout(stdio))
        });
        println!(
            "    {name} on the full disk: start answered in {took:?}: {out:?} {:?}",
            started.as_ref().err()
        );
        t.check(
            &format!("{name} starts on the full disk, runs, writes to its tmpfs, and is refused on its layer"),
            out.as_ref().is_some_and(|(code, out)| {
                *code == 0 && out == "/work/dir\nfits\n/a/new/place\nlayer-refused\n"
            }),
            (&out, started.err()),
        );
        vm.release(name);
    }
    // Nothing else broke: the container that was running runs, takes an exec, and the agent answers.
    let plan = vm.spec("idle", alpine, &shell("echo still running"));
    let exec = vm.exec("idle", plan).unwrap();
    vm.client.wait_exit(&exec).unwrap();
    let listed = volumes(vm, true).0;
    t.check(
        "the running container takes an exec, and the agent lists and measures volumes",
        vm.client.stdout(&exec) == "still running\n"
            && listed
                .iter()
                .any(|v| v.name == "fill" && v.bytes > Some(100 << 20)),
        (vm.client.stdout(&exec), &listed),
    );
    t.check(
        "full was said once, however long it lasted",
        vm.client.disk.len() == 1,
        &vm.client.disk,
    );
    // Deleting data: the hog is stopped and its volume removed. No restart of the agent or the VM.
    signal(vm, "hog", 9, true);
    vm.client.wait_exit(&hog).unwrap();
    vm.release("hog");
    let removing = Instant::now();
    vm.call(Op::VolumeRemove {
        name: "fill".into(),
    })
    .unwrap();
    let event = disk_event(vm, 1);
    println!(
        "    after the volume was removed: event after {:?}: {event:?}; free for containers {}",
        removing.elapsed(),
        free(vm)
    );
    t.check(
        "the engine is told there is room again",
        event.is_some_and(|(full, free)| !full && free >= room_from),
        &vm.client.disk,
    );
    let (exit, out, _) = vm.run(
        "after",
        alpine,
        &shell("dd if=/dev/zero of=/on-the-layer bs=1M count=8 2>/dev/null; wc -c < /on-the-layer"),
    );
    t.check(
        "a container writes to the disk again, without a restart of anything",
        exit.code == 0 && out == "8388608\n",
        &out,
    );
    signal(vm, "idle", 9, true);
    vm.client.wait_exit(&idle).unwrap();
    vm.release("idle");
    vm.call(Op::VolumeRemove {
        name: "while-full".into(),
    })
    .unwrap();
}

/// `vmtest disk-full`: the scenario on a 512 MiB data image.
pub(crate) fn run(images: &[Image]) {
    let all: Vec<&Image> = images.iter().collect();
    let disk = data_disk("full", "512M");
    println!("a full data disk (a 512 MiB image)");
    let mut t = Tally::new();
    let mut vm = Vm::boot_with(&all, 1024, std::slice::from_ref(&disk.1));
    what_a_start_takes(&mut vm, images);
    fill_and_carry_on(&mut vm, images, &mut t);
    // A disk that is full when the agent boots: said at once, and a container still starts.
    let [alpine, ..] = images else { panic!() };
    vm.prepare("hog2", alpine);
    let plan = vm.spec(
        "hog2",
        alpine,
        &with(
            vec![volume("fill2", "/v")],
            "dd if=/dev/zero of=/v/big bs=1M 2>/dev/null; sync",
        ),
    );
    let hog = vm.start("hog2", plan).unwrap();
    vm.client.wait_exit(&hog).unwrap();
    vm.release("hog2");
    vm.shutdown();
    let mut vm = Vm::boot_with(&all, 1024, std::slice::from_ref(&disk.1));
    let event = disk_event(&mut vm, 0);
    println!(
        "    booted on the full disk, ready {:?} after VM start: event {event:?}",
        vm.ready_after()
    );
    t.check(
        "an agent that boots on a full disk says so",
        event.is_some_and(|(full, _)| full),
        &vm.client.disk,
    );
    let request = with(
        vec![volume("fill2", "/somewhere/new")],
        "rm /somewhere/new/big; echo deleted",
    );
    let (exit, out, err) = vm.run("cleaner", alpine, &request);
    t.check(
        "and a new container can be started on it to delete what filled it",
        exit.code == 0 && out == "deleted\n",
        (&out, &err),
    );
    let event = disk_event(&mut vm, 1);
    t.check(
        "after which there is room again",
        event.is_some_and(|(full, _)| !full),
        &vm.client.disk,
    );
    vm.call(Op::VolumeRemove {
        name: "fill2".into(),
    })
    .unwrap();
    vm.shutdown();
    let (clean, summary) = fsck(&disk.0);
    println!("    e2fsck -fn after all of it: {summary}");
    t.check("e2fsck -fn finds the file system clean", clean, &summary);
    if clean {
        let _ = std::fs::remove_file(&disk.0);
    }
    t.finish();
}
