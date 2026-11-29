//! `vmtest binds-bench`: the same work on a bind from the Mac, on a named volume, on the container's
//! writable layer, and on the Docker engine of this machine (Colima) with its own bind; then the mount and
//! kernel settings that might matter, tried one at a time.
//!
//! Every time is taken inside the guest by the script itself (`time.monotonic`), three runs each. "cold" is
//! after `drop_caches` in the guest (the Mac's own cache is not emptied); "warm" is the same thing again at
//! once.

use std::collections::BTreeMap;
use std::process::Command;

use doze_runspec::{ContainerRequest, Mount};

use super::files::mac;
use super::trees::make_tree;
use super::{Rig, bind};
use crate::scenarios::Tally;
use crate::shell;

const SCRIPT: &str = r#"
import os, subprocess, sys, time
d, src, runs = sys.argv[1], sys.argv[2], int(sys.argv[3])
only = sys.argv[4].split(",") if len(sys.argv) > 4 else None
def sh(c): return subprocess.run(c, shell=True, capture_output=True, text=True)
def drop():
    os.sync(); open("/proc/sys/vm/drop_caches", "w").write("3")
def timed(label, c, cold=True):
    if only and label.split(" ")[0] not in only: return
    if cold: drop()
    t = time.monotonic(); r = sh(c); dt = time.monotonic() - t
    print("%s\t%.3f\t%s" % (label, dt, (r.stdout.strip() or r.stderr.strip())[-60:].replace("\n", " ")), flush=True)
sh("git config --global --add safe.directory '*'")
os.makedirs(d, exist_ok=True)
if d != src and not os.path.exists(d + "/node_modules"):
    sh("cp -a %s/node_modules %s/repo %s/" % (src, src, d))
sh("cd %s/repo && git status --porcelain" % d)
small = "import os\nos.makedirs('%s/out')\nfor n in range(5000):\n    with open('%s/out/f%%d' %% n, 'wb') as f: f.write(b'x' * 1024)\nos.sync()" % (d, d)
for run in range(runs):
    walk = "find %s/node_modules -type f -size +0c | wc -l" % d
    timed("walk cold", walk); timed("walk warm", walk, False)
    read = "find %s/node_modules -type f -exec cat {} + | wc -c" % d
    timed("read cold", read); timed("read warm", read, False)
    timed("small write 5000", "python3 -c \"%s\" && ls %s/out | wc -l" % (small, d))
    sh("rm -rf %s/out" % d)
    status = "cd %s/repo && git status --porcelain | wc -l" % d
    timed("status cold", status); timed("status warm", status, False)
    timed("big write 1GiB", "dd if=/dev/zero of=%s/big bs=1M count=1024 conv=fsync 2>&1 | tail -1" % d)
    timed("bigread cold 1GiB", "dd if=%s/big of=/dev/null bs=1M 2>&1 | tail -1" % d)
    os.remove(d + "/big")
"#;

/// The rows of one place: label to the seconds of each run.
type Times = BTreeMap<String, Vec<f64>>;

fn parse(out: &str) -> Times {
    let mut times = Times::new();
    for line in out.lines() {
        let mut parts = line.split('\t');
        if let (Some(label), Some(seconds)) =
            (parts.next(), parts.next().and_then(|s| s.parse().ok()))
        {
            times.entry(label.to_owned()).or_default().push(seconds);
        }
    }
    times
}

fn median(runs: &[f64]) -> f64 {
    let mut sorted = runs.to_vec();
    sorted.sort_by(f64::total_cmp);
    sorted.get(sorted.len() / 2).copied().unwrap_or(f64::NAN)
}

fn load() -> String {
    let uptime = Command::new("uptime").output().unwrap();
    let text = String::from_utf8_lossy(&uptime.stdout).into_owned();
    text.rsplit("load averages:")
        .next()
        .unwrap_or_default()
        .trim()
        .to_owned()
}

fn table(places: &[(&str, &Times)]) {
    let labels: Vec<&String> = places
        .first()
        .map(|(_, t)| t.keys().collect())
        .unwrap_or_default();
    for label in labels {
        println!("  {label}");
        for (place, times) in places {
            let runs = times.get(label).cloned().unwrap_or_default();
            let shown: Vec<String> = runs.iter().map(|s| format!("{s:.3}")).collect();
            println!(
                "    {place:<22} {} s (median {:.3})",
                shown.join(", "),
                median(&runs)
            );
        }
    }
}

fn ratios(what: &str, slow: &Times, fast: &Times) {
    let each = slow.iter().filter_map(|(label, runs)| {
        let other = fast.get(label)?;
        Some(format!("{label}: {:.1}x", median(runs) / median(other)))
    });
    println!("  {what}: {}", each.collect::<Vec<_>>().join("; "));
}

fn in_vm(rig: &mut Rig, mounts: Vec<Mount>, place: &str, more: &str) -> Times {
    let request = ContainerRequest {
        mounts,
        privileged: true,
        ..shell(&format!("python3 /b/bench.py {place} /b 3 {more}"))
    };
    let (exit, out, err) = rig.run(&request);
    assert!(
        exit.code == 0 && !out.is_empty(),
        "bench {place}: {out}\n{err}"
    );
    parse(&out)
}

/// The same script under the Docker engine of this machine, with its own bind of the same directory.
fn on_colima(dir: &std::path::Path, place: &str, volume: Option<&str>) -> Option<Times> {
    let bound = format!("{}:/b", dir.display());
    let mut args = vec![
        "run",
        "--rm",
        "--privileged",
        "--name",
        "doze-guest-bindbench",
        "-v",
        &bound,
    ];
    let named;
    if let Some(volume) = volume {
        named = format!("{volume}:/v");
        args.extend(["-v", &named]);
    }
    args.extend([
        "doze-guest-git:local",
        "python3",
        "/b/bench.py",
        place,
        "/b",
        "3",
    ]);
    let output = Command::new("docker").args(&args).output().ok()?;
    if !output.status.success() {
        println!(
            "  (docker run failed: {})",
            String::from_utf8_lossy(&output.stderr).trim()
        );
        return None;
    }
    Some(parse(&String::from_utf8_lossy(&output.stdout)))
}

const OPTIONS: &str = r#"
set -e
mkdir -p /o
try() {
  label=$1; opts=$2; ahead=$3
  if ! mount -t virtiofs -o "$opts" fixed /o 2>/tmp/err; then echo "option $label: refused: $(cat /tmp/err)"; return; fi
  dev=$(stat -c %d /o); bdi=/sys/class/bdi/0:$dev
  [ -n "$ahead" ] && echo "$ahead" > $bdi/read_ahead_kb
  echo "option $label: mounted ($(grep ' /o ' /proc/mounts | cut -d' ' -f4)), read_ahead_kb $(cat $bdi/read_ahead_kb)"
  python3 /b/bench.py /o /o 2 walk,read,bigread,big | sed "s/^/$label: /"
  umount /o
}
try default rw ""
try noatime rw,noatime ""
try readahead-4096 rw 4096
try readahead-0 rw 0
try dax rw,dax ""
try dax-always rw,dax=always ""
grep -E 'DAX|FUSE' /proc/config.gz 2>/dev/null || true
mount -t fusectl none /sys/fs/fuse/connections 2>/dev/null || true
for c in /sys/fs/fuse/connections/*; do echo "fuse connection $(basename $c): max_background $(cat $c/max_background) congestion_threshold $(cat $c/congestion_threshold)"; done
"#;

pub(crate) fn run() {
    let mut rig = Rig::boot_sharing(4096, Some("fixed"));
    println!("load averages at the start: {}", load());
    let tree = rig.dir.join("fixed");
    make_tree(&tree.join("node_modules"), 20_000);
    let source = format!("file://{}", crate::repo().display());
    let cloned = Command::new("git")
        .args(["clone", "-q", "--depth", "1", "--no-local", &source, "repo"])
        .current_dir(&tree)
        .status();
    assert!(cloned.unwrap().success(), "git clone");
    let files = mac("git", &["ls-files"], &tree.join("repo"))
        .lines()
        .count();
    std::fs::write(tree.join("bench.py"), SCRIPT).unwrap();
    println!("the tree: 20,000 files in node_modules; a repository of {files} files");
    let source = rig.host.source(&mut rig.vm, &tree, false).unwrap();
    let bound = bind(&source, "/b", false);
    let volume = Mount::Volume {
        name: Some("bench".into()),
        target: "/v".into(),
        read_only: false,
        nocopy: true,
        subpath: None,
    };
    rig.vm
        .call(doze_containers_proto::guest::Op::VolumeCreate {
            name: "bench".into(),
            uid: 0,
            gid: 0,
            mode: 0o755,
            anonymous: false,
        })
        .unwrap();
    // DOZE_BENCH_QUICK=1: our three places only, for a second look after a change.
    let quick = std::env::var_os("DOZE_BENCH_QUICK").is_some();
    let on_bind = in_vm(&mut rig, vec![bound.clone()], "/b", "");
    println!("load averages after the bind: {}", load());
    let on_volume = in_vm(&mut rig, vec![bound.clone(), volume], "/v", "");
    let on_layer = in_vm(&mut rig, vec![bound.clone()], "/layer", "");
    println!("load averages after the three in our VM: {}", load());
    let colima_bind = (!quick).then(|| on_colima(&tree, "/b", None)).flatten();
    let colima_volume = (!quick)
        .then(|| on_colima(&tree, "/v", Some("doze-guest-benchvol")))
        .flatten();
    let _ = Command::new("docker")
        .args(["volume", "rm", "doze-guest-benchvol"])
        .output();
    println!("load averages at the end: {}", load());
    let mut places = vec![
        ("our bind (virtio-fs)", &on_bind),
        ("our named volume", &on_volume),
        ("our writable layer", &on_layer),
    ];
    if let Some(times) = &colima_bind {
        places.push(("Colima bind", times));
    }
    if let Some(times) = &colima_volume {
        places.push(("Colima named volume", times));
    }
    table(&places);
    println!("ratios of medians:");
    ratios("our bind / our volume", &on_bind, &on_volume);
    ratios("our bind / our layer", &on_bind, &on_layer);
    if let (Some(bind), Some(volume)) = (&colima_bind, &colima_volume) {
        ratios("Colima bind / Colima volume", bind, volume);
        ratios("Colima bind / our bind", bind, &on_bind);
    }
    if quick {
        return rig.finish(&Tally::new());
    }
    // The settings, one at a time, on a device that shows the same directory from the start.
    let request = ContainerRequest {
        mounts: vec![bound],
        privileged: true,
        ..shell(OPTIONS)
    };
    let (_, out, err) = rig.run(&request);
    println!("settings (2 runs each):\n{out}{err}");
    println!("load averages after the settings: {}", load());
    let t = Tally::new();
    rig.finish(&t);
}
