//! What passing file changes on is worth and what it costs: a reader in a loop across saves by rename, and
//! 2,000 files changed at once.

use std::path::Path;
use std::time::{Duration, Instant};

use doze_runspec::ContainerRequest;

use super::Rig;
use super::watch::Bridge;
use crate::scenarios::Tally;

const READER: &str = r#"
import sys, time
missing = old = fresh = 0
end = time.time() + float(sys.argv[1])
while time.time() < end:
    want = open("/w/expect").read()
    try: got = open("/w/saved.txt").read()
    except FileNotFoundError: missing += 1; continue
    if got == want: fresh += 1
    else: old += 1
print("reads", missing + old + fresh, "missing", missing, "old", old)
"#;

/// A program that reads a file in a tight loop while the Mac saves it by rename every 300 ms: how many of its
/// reads fail or give the old file, without and with changes being passed on.
pub(super) fn stale_names(
    rig: &mut Rig,
    t: &mut Tally,
    tree: &Path,
    mount: doze_runspec::Mount,
    bridge: &mut Bridge,
) {
    let mut results = Vec::new();
    for helped in [false, true] {
        std::fs::write(tree.join("expect"), "version 0").unwrap();
        std::fs::write(tree.join("saved.txt"), "version 0").unwrap();
        let request = ContainerRequest {
            mounts: vec![mount.clone()],
            entrypoint: Some(vec![String::new()]),
            command: Some(vec![
                "python3".into(),
                "-c".into(),
                READER.into(),
                "7".into(),
            ]),
            ..ContainerRequest::default()
        };
        rig.vm.prepare("b-reader", &rig.tools);
        let spec = rig.vm.spec("b-reader", &rig.tools, &request);
        let stdio = rig.vm.start("b-reader", spec).unwrap();
        let start = Instant::now();
        let mut version = 0;
        let mut next = Duration::from_millis(500);
        while start.elapsed() < Duration::from_millis(6000) {
            if start.elapsed() >= next {
                version += 1;
                next += Duration::from_millis(300);
                // What the reader should find is written first, in place; then the save by rename.
                std::fs::write(tree.join("expect"), format!("version {version}")).unwrap();
                std::fs::write(tree.join(".tmp"), format!("version {version}")).unwrap();
                std::fs::rename(tree.join(".tmp"), tree.join("saved.txt")).unwrap();
            }
            if helped {
                bridge.pump(rig);
            }
            std::thread::sleep(Duration::from_micros(300));
        }
        rig.vm.wait_progressing("b-reader", &stdio).unwrap();
        let out = rig.vm.client.stdout(&stdio).trim().to_owned();
        rig.vm.release("b-reader");
        println!(
            "    {version} saves by rename, a reader in a loop, changes passed on: {helped}: {out}"
        );
        let number = |word: &str| -> u64 {
            let mut words = out.split(' ').skip_while(|w| *w != word);
            words
                .nth(1)
                .and_then(|n| n.parse().ok())
                .unwrap_or(u64::MAX)
        };
        results.push((number("reads"), number("missing") + number("old")));
    }
    let share = |(reads, bad): (u64, u64)| bad as f64 / reads.max(1) as f64;
    let (bare, helped) = (share(results[0]), share(results[1]));
    println!(
        "    reads that failed or were old: {:.1}% without, {:.2}% with",
        bare * 100.0,
        helped * 100.0
    );
    t.check(
        "after a save by rename the guest keeps the old name for up to a second; passing the change on cuts the bad reads at least tenfold",
        bare > 0.05 && helped < bare / 10.0,
        &results,
    );
}

/// What passing changes on costs: 2,000 files changed on the Mac at once.
pub(super) fn cost(rig: &mut Rig, tree: &Path, bridge: &mut Bridge) {
    let many = tree.join("many");
    std::fs::create_dir_all(&many).unwrap();
    for n in 0..2000 {
        std::fs::write(many.join(format!("f{n}")), "one").unwrap();
    }
    let settle = |bridge: &mut Bridge, rig: &mut Rig| {
        let mut quiet = Instant::now();
        let start = Instant::now();
        while quiet.elapsed() < Duration::from_millis(400)
            && start.elapsed() < Duration::from_secs(30)
        {
            let before = bridge.sent + bridge.echoes;
            bridge.pump(rig);
            if bridge.sent + bridge.echoes != before {
                quiet = Instant::now();
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        start.elapsed().saturating_sub(Duration::from_millis(400))
    };
    settle(bridge, rig);
    let (sent, echoes, spent) = (bridge.sent, bridge.echoes, bridge.spent);
    for n in 0..2000 {
        std::fs::write(many.join(format!("f{n}")), "two!").unwrap();
    }
    let took = settle(bridge, rig);
    println!(
        "    2,000 files changed on the Mac: {} paths passed on and {} echoes dropped, quiet again after {took:?}",
        bridge.sent - sent,
        bridge.echoes - echoes
    );
    println!(
        "    of that, {:?} in the agent's file-events requests",
        bridge.spent - spent
    );
}
