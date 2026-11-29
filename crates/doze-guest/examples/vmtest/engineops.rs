//! `vmtest engine-ops`: what the engine asks of a running container, on real images in the VM: the
//! processes of a postgres, a signal to one exec while another runs on, limits changed live, a tree copied
//! out of one container and into another, and a diff against what Docker reports for the same script.

use std::time::Instant;

use doze_containers_proto::guest::{Answer, ChangeKind, Op, ProcessInfo};
use doze_containers_proto::{ErrorCode, Fault, StreamTicket};
use doze_guest::tar::{Entry, Event, Kind, Reader};
use doze_runspec::{ContainerRequest, Resources, cgroup_plan};

use crate::scenarios::{Tally, signal, start};
use crate::servers::server_ready;
use crate::volumes::{data_disk, volume};
use crate::{Image, Vm, command, repo, shell};

fn golden(name: &str) -> String {
    let path = repo().join("crates/doze-guest/tests/cp-golden").join(name);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn load() -> String {
    let uptime = std::process::Command::new("uptime").output().unwrap();
    let text = String::from_utf8_lossy(&uptime.stdout).into_owned();
    text.split("load averages:")
        .nth(1)
        .unwrap_or_default()
        .trim()
        .to_owned()
}

fn sh(vm: &mut Vm, container: &str, image: &Image, script: &str) -> String {
    let asked = ContainerRequest {
        entrypoint: Some(vec![String::new()]),
        user: Some("0".to_owned()),
        ..shell(script)
    };
    let plan = vm.spec(container, image, &asked);
    let stdio = vm
        .exec(container, plan)
        .unwrap_or_else(|f| panic!("{}", f.message));
    let exit = vm.client.wait_exit(&stdio).unwrap();
    assert_eq!(exit.code, 0, "{script}: {}", vm.client.stderr(&stdio));
    vm.client.stdout(&stdio)
}

fn top(vm: &mut Vm, container: &str) -> Vec<ProcessInfo> {
    match vm.call(Op::Top {
        container: container.to_owned(),
    }) {
        Ok(Answer::Processes(all)) => all,
        other => panic!("{other:?}"),
    }
}

fn top_of_postgres(vm: &mut Vm, image: &Image, t: &mut Tally) {
    println!("top: the processes of postgres:16");
    let asked = ContainerRequest {
        env: vec!["POSTGRES_PASSWORD=doze".into()],
        mounts: vec![volume("pgtop", "/var/lib/postgresql/data")],
        ..ContainerRequest::default()
    };
    let server = start(vm, "pg", image, &asked);
    vm.client.wait_output(&server, server_ready).unwrap();
    let marker = ContainerRequest {
        entrypoint: Some(vec![String::new()]),
        ..command(&["sleep", "300"])
    };
    let plan = vm.spec("pg", image, &marker);
    let marker = vm.exec("pg", plan).unwrap();
    let began = Instant::now();
    let all = top(vm, "pg");
    let took = began.elapsed();
    for p in &all {
        println!(
            "    {:>6} {:>4} {:>6} uid {:>4} {} {:>8} µs  {}",
            p.pid,
            p.container_pid,
            p.ppid,
            p.uid,
            p.state,
            p.cpu_usec,
            p.command.join(" ")
        );
    }
    println!("    {} processes listed in {took:?}", all.len());
    let first = &all[0];
    t.check(
        "the first process is postgres, pid 1 inside, the image's user, with its start's ticket",
        first.container_pid == 1
            && first.uid == 999
            && first.command.first().is_some_and(|c| c == "postgres")
            && first.stdio.as_ref() == Some(&server),
        first,
    );
    let workers: Vec<&ProcessInfo> = all.iter().filter(|p| p.ppid == first.pid).collect();
    let titles: Vec<String> = workers.iter().map(|p| p.command.join(" ")).collect();
    let has = |title: &str| titles.iter().any(|t| t.starts_with(title));
    t.check(
        "its workers are listed as its children, each by the title it gave itself",
        workers.len() >= 5
            && has("postgres: checkpointer")
            && has("postgres: walwriter")
            && has("postgres: background writer")
            && workers.iter().all(|p| p.uid == 999 && p.stdio.is_none()),
        &titles,
    );
    let exec = all.iter().find(|p| p.stdio.as_ref() == Some(&marker));
    t.check(
        "the exec is listed once, as the program it ran, with the exec's ticket and its own user",
        exec.is_some_and(|p| p.command == ["sleep", "300"] && p.uid == 0)
            && all.len() == workers.len() + 2,
        exec,
    );
    let ids: Vec<String> = all.iter().map(|p| p.container_pid.to_string()).collect();
    let script = format!(
        "for p in {}; do [ -d /proc/$p ] || echo missing $p; done; echo checked",
        ids.join(" ")
    );
    t.check(
        "every listed process is one the container sees, under the number listed",
        sh(vm, "pg", image, &script) == "checked\n",
        &ids,
    );
    signal(vm, "pg", 2, false);
    vm.client.wait_exit(&server).unwrap();
    vm.client.wait_exit(&marker).ok();
    vm.release("pg");
}

fn signal_one(vm: &mut Vm, stdio: &StreamTicket, signal: i32) -> Result<Answer, Fault> {
    vm.call(Op::SignalProcess {
        stdio: stdio.clone(),
        signal,
    })
}

fn signal_one_exec(vm: &mut Vm, image: &Image, t: &mut Tally) {
    println!("signal-process: one exec of two");
    let main = start(vm, "sig", image, &command(&["sleep", "100000"]));
    let exec = |vm: &mut Vm, seconds: &str| {
        let plan = vm.spec("sig", image, &command(&["sleep", seconds]));
        vm.exec("sig", plan).unwrap()
    };
    let (hung, other) = (exec(vm, "5000"), exec(vm, "6000"));
    let began = Instant::now();
    signal_one(vm, &hung, 9).unwrap();
    let exit = vm.client.wait_exit(&hung).unwrap();
    println!("    killed and reported in {:?}", began.elapsed());
    let left: Vec<String> = top(vm, "sig").iter().map(|p| p.command.join(" ")).collect();
    t.check(
        "the exec named by its ticket ends with 137; the other exec and the container run on",
        exit.code == 137 && left == ["sleep 100000", "sleep 6000"],
        (exit, &left),
    );
    let gone = signal_one(vm, &hung, 9).unwrap_err();
    t.check(
        "its ticket then names nothing",
        gone.code == ErrorCode::NotFound,
        &gone,
    );
    signal_one(vm, &other, 15).unwrap();
    let ended = vm.client.wait_exit(&other).unwrap();
    signal_one(vm, &main, 9).unwrap();
    let last = vm.client.wait_exit(&main).unwrap();
    t.check(
        "a TERM to the other exec, then a KILL to the first process by its own ticket",
        ended.code == 143 && last.code == 137,
        (ended, last),
    );
    vm.release("sig");
}

fn update_limits(vm: &mut Vm, image: &Image, t: &mut Tally) {
    println!("update: memory and CPU limits of a running container");
    let cpus = vm.capabilities.cpus;
    let files = |resources: &Resources| cgroup_plan(resources, cpus).unwrap().files;
    let small = Resources {
        memory: 64 << 20,
        nano_cpus: 500_000_000,
        ..Resources::default()
    };
    let asked = ContainerRequest {
        resources: small.clone(),
        ..command(&["sleep", "100000"])
    };
    let main = start(vm, "upd", image, &asked);
    let limits = "cd /sys/fs/cgroup; cat memory.max cpu.max pids.max";
    let before = sh(vm, "upd", image, limits);
    let large = Resources {
        memory: 256 << 20,
        nano_cpus: 1_000_000_000,
        pids_limit: Some(64),
        ..Resources::default()
    };
    let began = Instant::now();
    let written = vm.call(Op::Update {
        container: "upd".to_owned(),
        files: files(&large),
    });
    let took = began.elapsed();
    let after = sh(vm, "upd", image, limits);
    println!(
        "    {} -> {} in {took:?}: {written:?}",
        before.replace('\n', " "),
        after.replace('\n', " ")
    );
    t.check(
        "the container's own cgroup files show the new limits",
        before == "67108864\n50000 100000\nmax\n" && after == "268435456\n100000 100000\n64\n",
        (&before, &after),
    );
    // The limit is the kernel's from that moment: 100 MB of memory would not have fitted in 64.
    let fits = "head -c 100000000 /dev/zero | tail -c 1 | wc -c";
    t.check(
        "a program that needs more than the old limit now runs",
        sh(vm, "upd", image, fits) == "1\n",
        (),
    );
    let mut bad = files(&small);
    bad.push(("cgroup.freeze".to_owned(), "1".to_owned()));
    let refused = vm
        .call(Op::Update {
            container: "upd".to_owned(),
            files: bad,
        })
        .unwrap_err();
    t.check(
        "a file that is no limit is refused by name, and nothing changes",
        refused.code == ErrorCode::Unsupported
            && refused
                .message
                .starts_with("cgroup.freeze cannot be changed")
            && sh(vm, "upd", image, limits) == after,
        &refused,
    );
    signal_one(vm, &main, 9).unwrap();
    vm.client.wait_exit(&main).unwrap();
    vm.release("upd");
}

/// Every entry of an archive with a checksum of its content, and how many bytes of content there were.
fn entries(tar: &[u8]) -> (Vec<(Entry, u64)>, u64) {
    let mut reader = Reader::new();
    let mut input = tar;
    let mut all: Vec<(Entry, u64)> = Vec::new();
    let mut bytes = 0;
    while let Some(event) = reader.next(&mut input).unwrap() {
        match event {
            Event::Entry(entry) => all.push((*entry, 0)),
            Event::Data(data) => {
                bytes += data.len() as u64;
                let sum = &mut all.last_mut().unwrap().1;
                *sum = data.iter().fold(*sum, |sum, byte| {
                    sum.wrapping_mul(1_099_511_628_211)
                        .wrapping_add(u64::from(*byte))
                });
            }
            Event::EndOfEntry | Event::End => {}
        }
    }
    assert!(reader.ended());
    (all, bytes)
}

fn copy_out_and_in(vm: &mut Vm, alpine: &Image, node: &Image, t: &mut Tally) {
    println!("cp: a tree out of one container and into another");
    // Out of a container that was never started: its root is there from `prepare`.
    vm.prepare("from", node);
    let began = Instant::now();
    let (stat, tar) = vm.client.archive_get("from", "/usr/local").unwrap();
    let out_took = began.elapsed();
    let (original, bytes) = entries(&tar);
    let count = |kind: Kind| original.iter().filter(|(e, _)| e.kind == kind).count();
    println!(
        "    out: {} entries ({} files, {} directories, {} links), {:.1} MB of content, a {:.1} MB archive in {out_took:?} ({:.0} MB/s)",
        original.len(),
        count(Kind::File),
        count(Kind::Dir),
        count(Kind::Symlink),
        bytes as f64 / 1e6,
        tar.len() as f64 / 1e6,
        tar.len() as f64 / 1e6 / out_took.as_secs_f64()
    );
    t.check(
        "/usr/local of node:22-slim (node itself, npm, links) comes out as an archive of a few thousand entries",
        stat.name == "local" && original.len() > 1000 && count(Kind::Symlink) > 0,
        (&stat, original.len()),
    );
    let main = start(vm, "into", alpine, &command(&["sleep", "100000"]));
    sh(vm, "into", alpine, "mkdir /copied");
    let began = Instant::now();
    vm.client
        .archive_put("into", "/copied", &tar, (false, None))
        .unwrap();
    let in_took = began.elapsed();
    println!(
        "    in: unpacked in {in_took:?} ({:.0} MB/s)",
        tar.len() as f64 / 1e6 / in_took.as_secs_f64()
    );
    let (_, again) = vm.client.archive_get("into", "/copied/local").unwrap();
    let (copied, _) = entries(&again);
    let differing: Vec<_> = original
        .iter()
        .zip(&copied)
        .filter(|(a, b)| a != b)
        .take(3)
        .collect();
    t.check(
        "read back out of the other container, every entry is the same: name, kind, mode, owner, time, target, content",
        original.len() == copied.len() && differing.is_empty(),
        &differing,
    );
    let seen = sh(
        vm,
        "into",
        alpine,
        "cd /copied/local && ls | head -3 | tr '\\n' ' '; find . | wc -l",
    );
    t.check(
        "and the running container sees the tree",
        seen.trim().ends_with(&original.len().to_string()),
        &seen,
    );
    vm.release("from");
    signal_one(vm, &main, 9).unwrap();
    vm.client.wait_exit(&main).unwrap();
    vm.release("into");
}

fn diff_as_docker(vm: &mut Vm, image: &Image, t: &mut Tally) {
    println!("diff: known changes, against what Docker reports for the same script");
    let asked = shell(&golden("diff-script.sh"));
    let main = start(vm, "diff", image, &asked);
    let exit = vm.client.wait_exit(&main).unwrap();
    assert_eq!(exit.code, 0, "{}", vm.client.stderr(&main));
    let began = Instant::now();
    let all = vm.client.changes("diff", false).unwrap();
    let took = began.elapsed();
    let mut lines: Vec<String> = all
        .iter()
        .map(|change| {
            let letter = match change.kind {
                ChangeKind::Modified => 'C',
                ChangeKind::Added => 'A',
                ChangeKind::Deleted => 'D',
            };
            format!("{letter} {}", change.path)
        })
        .collect();
    lines.sort();
    let recorded: Vec<String> = golden("recorded/diff.txt")
        .lines()
        .map(str::to_owned)
        .collect();
    println!("    {} changes in {took:?}", lines.len());
    t.check(
        "the same 26 changes Docker's engine listed (recorded on Colima), over EROFS layers",
        lines == recorded,
        (&lines, &recorded),
    );
    t.check(
        "the same list on a stream of its own",
        vm.client.changes("diff", true).unwrap() == all,
        (),
    );
    let began = Instant::now();
    let export = vm.client.export("diff").unwrap();
    let took = began.elapsed();
    let (exported, _) = entries(&export);
    let has = |path: &str| exported.iter().any(|(e, _)| e.path == path.as_bytes());
    println!(
        "    export: {} entries, {:.1} MB in {took:?}",
        exported.len(),
        export.len() as f64 / 1e6
    );
    t.check(
        "an export is the image with the changes: what was added is in it, what was deleted is not",
        has("work/a/b/one")
            && has("etc/issue.moved")
            && has("bin/busybox")
            && !has("etc/motd")
            && !has("media/cdrom"),
        exported.len(),
    );
    vm.release("diff");
}

pub(crate) fn run(images: &[Image]) {
    let [alpine, node, postgres] = images else {
        panic!()
    };
    let disk = data_disk("engine-ops", "64G");
    let all: Vec<&Image> = images.iter().collect();
    let mut vm = Vm::boot_with(&all, 1024, std::slice::from_ref(&disk.1));
    println!("engine-ops (load averages at the start: {})", load());
    let mut t = Tally::new();
    top_of_postgres(&mut vm, postgres, &mut t);
    signal_one_exec(&mut vm, alpine, &mut t);
    update_limits(&mut vm, alpine, &mut t);
    copy_out_and_in(&mut vm, alpine, node, &mut t);
    diff_as_docker(&mut vm, alpine, &mut t);
    println!("(load averages at the end: {})", load());
    vm.shutdown();
    let _ = std::fs::remove_file(&disk.0);
    t.finish();
}
