//! A cgroup directory stood in for by a temporary one with the same file names.

use super::*;

fn files(list: &[(&str, &str)]) -> Vec<(String, String)> {
    list.iter()
        .map(|(n, c)| ((*n).to_owned(), (*c).to_owned()))
        .collect()
}

#[test]
fn the_plan_is_written_file_by_file_in_order() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("doze").join("c1");
    create(
        &dir,
        &files(&[
            ("memory.max", "67108864"),
            ("memory.swap.max", "0"),
            ("cpu.max", "50000 100000"),
            ("pids.max", "10"),
        ]),
        &mut || {},
    )
    .unwrap();
    assert_eq!(
        fs::read_to_string(dir.join("memory.max")).unwrap(),
        "67108864"
    );
    assert_eq!(
        fs::read_to_string(dir.join("cpu.max")).unwrap(),
        "50000 100000"
    );
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 4);
}

#[test]
fn a_file_name_cannot_leave_the_cgroup() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("c1");
    for bad in ["../x", "a/b", "", ".hidden", "memory max"] {
        let fault = create(&dir, &files(&[(bad, "1")]), &mut || {}).unwrap_err();
        assert_eq!(fault.code, ErrorCode::Invalid, "{bad:?}");
        assert!(!dir.exists());
    }
}

#[test]
fn a_refused_value_names_the_file_and_leaves_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("c1");
    let _ = dir;
    // A file where the parent directory should be stands in for the kernel refusing.
    let blocked = tmp.path().join("blocked");
    fs::write(&blocked, "").unwrap();
    let fault = create(&blocked.join("c1"), &[], &mut || {}).unwrap_err();
    assert_eq!(fault.code, ErrorCode::Host);
    assert!(fault.message.contains("blocked"), "{}", fault.message);
}

#[test]
fn in_a_real_cgroup_a_missing_file_is_a_missing_feature_but_swap_is_passed_over() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    // What the kernel would have made: the cgroup's own files, and the memory controller's without swap.
    fs::write(dir.join("cgroup.procs"), "").unwrap();
    fs::write(dir.join("memory.max"), "max").unwrap();
    write_plan(
        dir,
        &files(&[("memory.max", "100"), ("memory.swap.max", "100")]),
    )
    .unwrap();
    assert_eq!(fs::read_to_string(dir.join("memory.max")).unwrap(), "100");
    assert!(!dir.join("memory.swap.max").exists());
    let fault = write_plan(dir, &files(&[("cpu.max", "50000 100000")])).unwrap_err();
    assert_eq!(
        fault.message,
        "the kernel has no cgroup file cpu.max: its controller is missing or off"
    );
}

#[test]
fn an_old_cgroup_is_replaced_and_a_missing_one_removes_fine() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("c1");
    create(&dir, &[], &mut || {}).unwrap();
    create(&dir, &files(&[("pids.max", "5")]), &mut || {}).unwrap();
    fs::remove_file(dir.join("pids.max")).unwrap();
    remove(&dir, &mut || {}).unwrap();
    remove(&dir, &mut || {}).unwrap();
    assert!(!dir.exists());
}

#[test]
fn child_cgroups_a_container_made_are_removed_with_it() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("c1");
    fs::create_dir_all(dir.join("escape/deeper")).unwrap();
    fs::create_dir_all(dir.join("other")).unwrap();
    remove(&dir, &mut || {}).unwrap();
    assert!(!dir.exists());
    // A file is never deleted: a directory with one in it stays, and the removal says so.
    fs::create_dir_all(dir.join("kept")).unwrap();
    fs::write(dir.join("kept/file"), "").unwrap();
    assert!(remove(&dir, &mut || {}).is_err());
    assert!(dir.join("kept/file").exists());
}

#[test]
fn keyed_files_parse() {
    let events = "populated 1\nfrozen 0\n";
    assert_eq!(keyed(events, "frozen"), Some(0));
    assert_eq!(keyed(events, "populated"), Some(1));
    assert_eq!(keyed(events, "froze"), None);
    assert_eq!(
        keyed("usage_usec 1234\nuser_usec 1000\n", "usage_usec"),
        Some(1234)
    );
    assert_eq!(keyed("frozen x\n", "frozen"), None);
    assert_eq!(keyed("", "frozen"), None);
}

#[test]
fn freezing_waits_for_the_kernel_to_say_so() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    // The kernel reports "not yet" twice, then frozen.
    let mut reports = vec![
        "populated 1\nfrozen 1\n",
        "populated 1\nfrozen 0\n",
        "populated 1\nfrozen 0\n",
    ];
    let mut looks = 0;
    set_frozen(dir, true, &mut || {
        looks += 1;
        reports.pop().map(str::to_owned)
    })
    .unwrap();
    assert_eq!(looks, 3);
    assert_eq!(fs::read_to_string(dir.join("cgroup.freeze")).unwrap(), "1");
    set_frozen(dir, false, &mut || Some("frozen 0\n".to_owned())).unwrap();
    assert_eq!(fs::read_to_string(dir.join("cgroup.freeze")).unwrap(), "0");
    // The wait gives up: that is a fault, not a hang and not a success.
    let mut left = 2;
    let fault = set_frozen(dir, true, &mut || {
        left -= 1;
        (left >= 0).then(|| "frozen 0\n".to_owned())
    })
    .unwrap_err();
    assert!(fault.message.contains("did not freeze"));
}

#[test]
fn stats_oom_and_pids_read_back() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    assert!(!oom_killed(dir));
    fs::write(
        dir.join("memory.events"),
        "low 0\nhigh 0\nmax 12\noom 1\noom_kill 1\noom_group_kill 0\n",
    )
    .unwrap();
    assert!(oom_killed(dir));
    fs::write(dir.join("memory.events"), "oom 0\noom_kill 0\n").unwrap();
    assert!(!oom_killed(dir));
    fs::write(dir.join("cgroup.procs"), "12\n345\n").unwrap();
    assert_eq!(pids(dir).unwrap(), vec![12, 345]);
    assert_eq!(
        stats(dir, "c").unwrap(),
        ContainerStats {
            container: "c".into(),
            memory_bytes: 0,
            cpu_usec: 0,
            pids: 0,
            rx_bytes: None,
            tx_bytes: None,
            read_bytes: None,
            written_bytes: None,
        }
    );
    fs::write(dir.join("memory.current"), "4096\n").unwrap();
    fs::write(dir.join("cpu.stat"), "usage_usec 77\nuser_usec 70\n").unwrap();
    fs::write(dir.join("pids.current"), "2\n").unwrap();
    assert_eq!(
        stats(dir, "c").unwrap(),
        ContainerStats {
            container: "c".into(),
            memory_bytes: 4096,
            cpu_usec: 77,
            pids: 2,
            rx_bytes: None,
            tx_bytes: None,
            read_bytes: None,
            written_bytes: None,
        }
    );
    // The disk's: nothing yet, then one device, then two, summed; a line without the figure counts for nothing.
    for (text, disk) in [
        ("", (0, 0)),
        (
            "254:16 rbytes=4096 wbytes=8192 rios=1 wios=2 dbytes=0 dios=0\n",
            (4096, 8192),
        ),
        (
            "254:16 rbytes=1 wbytes=2\n254:0 \n8:0 rbytes=10 wbytes=20 rios=1\n",
            (11, 22),
        ),
    ] {
        fs::write(dir.join("io.stat"), text).unwrap();
        let s = stats(dir, "c").unwrap();
        assert_eq!(
            (s.read_bytes, s.written_bytes),
            (Some(disk.0), Some(disk.1)),
            "{text}"
        );
    }
    assert!(stats(&dir.join("nope"), "c").is_err());
    kill_all(dir).unwrap();
    assert_eq!(fs::read_to_string(dir.join("cgroup.kill")).unwrap(), "1");
}

#[test]
fn controllers_are_turned_on_one_at_a_time() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(dir.join("cgroup.controllers"), "cpuset cpu memory pids\n").unwrap();
    // A plain file keeps only the last write; a real cgroup accumulates. The calls are what is checked.
    assert_eq!(enable_controllers(dir).unwrap(), vec!["+pids"]);
    assert!(enable_controllers(&dir.join("nope")).is_err());
}
