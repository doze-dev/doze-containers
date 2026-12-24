//! Power cuts at random moments while volumes are being made and filled, and the data disk's speed.

use std::time::{Duration, Instant};

use doze_containers_proto::guest::{Answer, Op};
use doze_runspec::{ContainerRequest, Mount};

use crate::scenarios::Tally;
use crate::volumes::{comparable, data_disk, fsck, manifest, reference};
use crate::{Image, Vm, shell};

fn node_modules(name: &str) -> ContainerRequest {
    let mount = Mount::Volume {
        name: Some(name.into()),
        target: "/usr/local/lib/node_modules".into(),
        read_only: false,
        nocopy: false,
        subpath: None,
    };
    ContainerRequest {
        entrypoint: Some(vec!["true".into()]),
        command: Some(vec![]),
        mounts: vec![mount],
        ..ContainerRequest::default()
    }
}

/// Six times: volumes are made and filled one after another (4,500 entries each, about 0.3 s), and the VM's
/// process is killed at a moment chosen without regard to where that is. After each, on the next boot, every
/// volume that exists must hold exactly what Docker would have put there once it has been mounted again: a
/// whole one because it was left alone, a cut-off one because it was emptied and filled again. A volume that
/// looked whole and was not would show here as a manifest that differs.
pub(crate) fn random_cuts(images: &[Image]) {
    let [alpine, node, _] = images else { panic!() };
    let disk = data_disk("cuts", "64G");
    let wanted = comparable(&std::fs::read_to_string(reference().join("node.manifest")).unwrap());
    let mut t = Tally::new();
    let mut seed = 0x2545_F491_4F6C_DD1D_u64;
    let (mut whole, mut redone, mut absent) = (0, 0, 0);
    for round in 0..6 {
        let mut vm = Vm::boot_with(&[alpine, node], 1024, std::slice::from_ref(&disk.1));
        // What the last cut left: check every volume, then clear them.
        let Ok(Answer::Volumes { volumes, .. }) = vm.call(Op::VolumeList { sizes: false }) else {
            panic!()
        };
        for volume in &volumes {
            let before = comparable(&manifest(&mut vm, alpine, &volume.name));
            let (exit, _, err) = vm.run("remount", node, &node_modules(&volume.name));
            assert_eq!(exit.code, 0, "{err}");
            let after = comparable(&manifest(&mut vm, alpine, &volume.name));
            if before == wanted {
                whole += 1
            } else {
                redone += 1
            }
            t.check(&format!("round {round}: {} holds exactly Docker's content after the cut ({} entries before it was mounted again)", volume.name, before.len()), after == wanted, (after.len(), wanted.len()));
            vm.call(Op::VolumeRemove {
                name: volume.name.clone(),
            })
            .unwrap();
        }
        if round == 5 {
            vm.shutdown();
            break;
        }
        // Fill volumes one after another on a thread of the agent's making; cut the power somewhere in it.
        seed = seed
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        let cut_after = Duration::from_millis(40 + (seed >> 33) % 900);
        let began = Instant::now();
        let mut made = 0;
        while began.elapsed() < cut_after {
            let name = format!("r{round}-v{made}");
            vm.prepare(&name, node);
            let plan = vm.spec(&name, node, &node_modules(&name));
            let stdio = vm.ticket();
            // Sent and not waited for: the cut may come before the answer.
            let op = Op::Start {
                container: name.clone(),
                plan: Some(Box::new(plan)),
                stop_signal: 15,
                stop_secs: 0,
                stdio,
            };
            let patience = std::mem::replace(
                &mut vm.client.patience,
                cut_after.saturating_sub(began.elapsed()),
            );
            let _ = vm.client.call(op);
            vm.client.patience = patience;
            made += 1;
        }
        println!("    round {round}: power cut {cut_after:?} in, with {made} volume(s) begun");
        absent += made;
        vm.power_cut();
    }
    println!(
        "    over 5 cuts: {} volumes found whole, {} found cut off and filled again, the rest never came to be",
        whole, redone
    );
    let _ = absent;
    let (clean, summary) = fsck(&disk.0);
    t.check(
        "e2fsck -fn finds the file system clean after five power cuts and a clean stop",
        clean,
        &summary,
    );
    if clean {
        let _ = std::fs::remove_file(&disk.0);
    }
    t.finish();
}

fn seconds(text: &str) -> Vec<f64> {
    text.split_whitespace()
        .filter_map(|word| word.parse().ok())
        .collect()
}

/// Sequential write and read of 1 GiB, and 50,000 small files, in a volume and in the writable layer; 3 runs.
pub(crate) fn disk_bench(images: &[Image]) {
    let [alpine, ..] = images else { panic!() };
    let disk = data_disk("bench", "64G");
    let mut vm = Vm::boot_with(&[alpine], 2048, std::slice::from_ref(&disk.1));
    vm.client.patience = Duration::from_secs(900);
    // Times from /proc/uptime (10 ms steps), inside the guest, around each command; the page cache is emptied
    // before the read, which is why the container is privileged.
    let script = r#"
t() { awk '{print $1}' /proc/uptime; }
for where in /v /layer; do
  mkdir -p $where; cd $where
  for run in 1 2 3; do
    a=$(t); dd if=/dev/zero of=big bs=1M count=1024 conv=fsync 2>/dev/null; b=$(t)
    sync; echo 3 > /proc/sys/vm/drop_caches
    c=$(t); dd if=big of=/dev/null bs=1M 2>/dev/null; d=$(t)
    rm big; mkdir small; cd small
    e=$(t); seq 1 50000 | xargs touch; sync; f=$(t)
    echo 3 > /proc/sys/vm/drop_caches
    g=$(t); find . -type f -size -1 | wc -l > /dev/null; h=$(t)
    cd ..; i=$(t); rm -rf small; sync; j=$(t)
    echo "$where $a $b $c $d $e $f $g $h $i $j"
  done
done"#;
    let mount = Mount::Volume {
        name: Some("bench".into()),
        target: "/v".into(),
        read_only: false,
        nocopy: true,
        subpath: None,
    };
    let (exit, out, err) = vm.run(
        "bench",
        alpine,
        &ContainerRequest {
            privileged: true,
            mounts: vec![mount],
            ..shell(script)
        },
    );
    assert_eq!(exit.code, 0, "{err}");
    println!(
        "1 GiB written with fsync, read back cold, then 50,000 empty files made, looked at cold, removed; MB/s and seconds, 3 runs each"
    );
    for line in out.lines() {
        let place = if line.starts_with("/v") {
            "a volume          "
        } else {
            "the writable layer"
        };
        let s = seconds(line);
        let span = |n: usize| s[n + 1] - s[n];
        println!(
            "  {place}: write {:.0} MB/s, read {:.0} MB/s, create 50k {:.2} s, stat 50k {:.2} s, remove 50k {:.2} s",
            1024.0 / span(0),
            1024.0 / span(2),
            span(4),
            span(6),
            span(8)
        );
    }
    vm.shutdown();
    let mut boots = Vec::new();
    for _ in 0..10 {
        let vm = Vm::boot_with(&[alpine], 1024, std::slice::from_ref(&disk.1));
        boots.push(vm.ready_after());
        vm.shutdown();
    }
    boots.sort();
    println!(
        "VM start to ready with 1 layer disk and the data disk: median {:?}, worst {:?}",
        (boots[4] + boots[5]) / 2,
        boots[9]
    );
    let _ = std::fs::remove_file(&disk.0);
}
