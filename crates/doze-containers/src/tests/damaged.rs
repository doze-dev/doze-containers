//! State that does not read: one container's record is set aside and the rest starts; a list of everything refuses.

use std::sync::Arc;

use doze_fs::fs::{Fs, FsFile, read_file};
use doze_fs::sim::SimFs;
use doze_runspec::{ContainerRequest, Mount};

use super::life::up;
use crate::engine::needs::RECORD_DAMAGED;
use crate::engine::{CreateSpec, Engine};
use crate::state::Store;
use crate::testkit::{FakeVmm, IMAGE, Registry, World, config, engine};

fn write(fs: &SimFs, name: &str, bytes: &[u8]) {
    let (file, _) = fs.open_or_create(&config().state().join(name)).unwrap();
    file.set_len(0).unwrap();
    file.write_all_at(bytes, 0).unwrap();
}

fn named(name: &str) -> CreateSpec {
    CreateSpec {
        name: Some(name.into()),
        image: IMAGE.into(),
        request: ContainerRequest {
            mounts: vec![Mount::Volume {
                name: Some(format!("{name}-data")),
                target: "/data".into(),
                read_only: false,
                nocopy: false,
                subpath: None,
            }],
            ..ContainerRequest::default()
        },
        ..CreateSpec::default()
    }
}

#[test]
fn one_damaged_container_record_is_set_aside_and_the_rest_starts() {
    let (fs, world, first) = up();
    let bad = first.create(named("bad")).unwrap().id;
    let good = first.create(named("good")).unwrap().id;
    first.start(&bad).unwrap();
    first.start(&good).unwrap();
    drop(first);
    for ending in ["json", "run"] {
        write(&fs, &format!("containers/{bad}.{ending}"), b"{\"id\":");
    }
    // Twice: what is set aside stays known at the next start.
    for start in ["first", "next"] {
        let next = engine(&fs, &world, config());
        next.resume();
        assert!(next.inspect(&bad).is_err());
        assert_eq!(next.inspect(&good).unwrap().name, "good");
        assert_eq!(
            super::life::phase(&next, &good),
            crate::state::Phase::Running
        );
        let needs = next.lock().needs.clone();
        let said = needs.iter().find(|n| n.kind == RECORD_DAMAGED).unwrap();
        assert!(said.fault.message.contains(&bad), "{start}: {said:?}");
        let kept = config().state().join("damaged").join(format!("{bad}.json"));
        assert_eq!(read_file(&fs, &kept).unwrap().unwrap(), b"{\"id\":");
        // Nothing of it goes: not its files in the guest, not its layers, and no volume as unused.
        assert!(world.state.lock().unwrap().released.is_empty(), "{start}");
        let why = next.remove_unused(vec!["bad-data".into()]).unwrap_err();
        assert!(why.message.contains("damaged"), "{why:?}");
        assert!(next.volumes().iter().any(|(v, _)| v.name == "bad-data"));
    }
}

#[test]
fn a_whole_unflushed_record_stands_in_for_a_damaged_one() {
    let (fs, _world, first) = up();
    let id = first.create(named("pg")).unwrap().id;
    first.start(&id).unwrap();
    drop(first);
    write(&fs, &format!("containers/{id}.json"), b"");
    let store = Store::open(fs, &config().state()).unwrap();
    assert_eq!(store.containers[&id].name, "pg");
    assert!(store.aside.is_empty());
}

#[test]
fn a_damaged_list_refuses_and_says_what_to_do() {
    for name in ["volumes.json", "images.json"] {
        let (fs, _world, first) = up();
        first.create(named("pg")).unwrap();
        drop(first);
        write(&fs, name, b"\0\0");
        let world = Arc::new(World::default());
        let vmm = Arc::new(FakeVmm(world));
        let opened = Engine::open(config(), fs.clone(), vmm, Box::new(Registry::new("no")));
        let why = opened.err().unwrap().to_string();
        assert!(why.contains(name), "{why}");
        assert!(why.contains("still on the engine's disk"), "{why}");
        assert!(why.contains("move it aside"), "{why}");
        let left = read_file(&fs, &config().state().join(name)).unwrap();
        assert_eq!(left.as_deref(), Some(&b"\0\0"[..]), "left as it was");
    }
}

/// The state directory went while the VM ran: to the next daemon every container in it was one that had been removed, and
/// it killed them and had their files released.
#[test]
fn containers_that_run_and_have_no_record_at_all_are_asked_to_end_and_their_files_stay() {
    use doze_guest::agent::OWN_STOP;
    let (_fs, world, first) = up();
    let id = first.create(named("pg")).unwrap().id;
    first.start(&id).unwrap();
    drop(first);
    world.state.lock().unwrap().signals.clear();
    let fresh = SimFs::new();
    // The first daemon does not come to ask the guest; a container is made meanwhile, so the next one has a record.
    let second = engine(&fresh, &world, config());
    second.pull(IMAGE, None, &mut |_| {}).unwrap();
    second.create(named("new")).unwrap();
    drop(second);
    for start in ["first", "next"] {
        let next = engine(&fresh, &world, config());
        next.resume();
        let state = world.state.lock().unwrap();
        assert!(state.released.is_empty(), "{start}: {:?}", state.released);
        assert!(state.signals.contains(&(id.clone(), OWN_STOP)));
        assert!(!state.signals.contains(&(id.clone(), 9)), "{start}");
        drop(state);
        let kept = config().state().join("damaged").join(format!("{id}.json"));
        assert!(read_file(&fresh, &kept).unwrap().is_some(), "{start}");
        let needs = next.lock().needs.clone();
        assert!(needs.iter().any(|n| n.subject == id), "{start}: {needs:?}");
    }
}

/// The notice says how its files are freed, and that does it.
#[test]
fn a_container_set_aside_is_removed_by_its_id() {
    let (fs, world, first) = up();
    let bad = first.create(named("bad")).unwrap().id;
    first.start(&bad).unwrap();
    drop(first);
    for ending in ["json", "run"] {
        write(&fs, &format!("containers/{bad}.{ending}"), b"{");
    }
    // It hears no signal but the last.
    world.state.lock().unwrap().deaf.push(bad.clone());
    let next = engine(&fs, &world, config());
    next.resume();
    let short = &bad[..12];
    let needs = next.lock().needs.clone();
    let said = &needs.iter().find(|n| n.subject == bad).unwrap().fault;
    assert!(
        said.message.contains(&format!("docker rm {short}")),
        "{said:?}"
    );
    let why = next.remove(short, false, false).unwrap_err();
    assert!(why.message.contains("is running"), "{why:?}");
    assert!(next.remove(&bad[..4], true, false).is_err(), "too short");

    let socket = super::doze::listening(&next, "asiderm");
    let mut stream = std::os::unix::net::UnixStream::connect(&socket).unwrap();
    let request = format!(
        "DELETE /containers/{short}?force=1 HTTP/1.1\r\nHost: docker\r\nConnection: close\r\n\r\n"
    );
    std::io::Write::write_all(&mut stream, request.as_bytes()).unwrap();
    let answer = std::io::read_to_string(stream).unwrap();
    assert!(answer.starts_with("HTTP/1.1 204"), "{answer}");
    crate::testkit::eventually("released", || {
        world.state.lock().unwrap().released == [(bad.clone(), Vec::new())]
    });
    assert!(next.lock().needs.iter().all(|n| n.subject != bad));
    assert!(next.volumes().iter().any(|(v, _)| v.name == "bad-data"));
    let store = Store::open(fs.process_restart(), &config().state()).unwrap();
    assert!(store.aside.is_empty());
    assert!(
        !next
            .remove_unused(vec!["bad-data".into()])
            .unwrap()
            .is_empty()
    );
}

/// What is kept for a record set aside is kept while the record is there: put back or thrown away, the engine sees it
/// without a new start.
#[test]
fn a_record_that_is_gone_from_the_folder_holds_nothing_any_more() {
    let (fs, world, first) = up();
    let bad = first.create(named("bad")).unwrap().id;
    drop(first);
    write(&fs, &format!("containers/{bad}.json"), b"{");
    let next = engine(&fs, &world, config());
    next.resume();
    let unused = || next.remove_unused(vec!["bad-data".into()]);
    assert!(unused().is_err());
    // Nor does a layer go that it may be made of.
    next.remove_image(IMAGE, true).unwrap();
    let layers = || fs.list_dir(&config().layers()).unwrap().len();
    let held = layers();
    assert!(held > 0);
    let kept = config().state().join("damaged").join(format!("{bad}.json"));
    fs.remove_file(&kept).unwrap();
    assert_eq!(unused().unwrap(), ["bad-data"]);
    assert!(next.lock().needs.iter().all(|n| n.subject != bad));
    next.reclaim_disk(false, false).unwrap();
    assert!(layers() < held);
}

/// A person makes the container again at once, as the notice says, while the old one is still ending.
#[test]
fn nothing_starts_on_the_data_of_one_set_aside_that_still_runs() {
    let (fs, world, first) = up();
    let old = first.create(named("pg")).unwrap().id;
    first.start(&old).unwrap();
    drop(first);
    for ending in ["json", "run"] {
        write(&fs, &format!("containers/{old}.{ending}"), b"{");
    }
    {
        let mut state = world.state.lock().unwrap();
        state.deaf.push(old.clone());
        state.mounted.insert("pg-data".into(), old.clone());
        state.volumes.push("pg-data".into());
    }
    let next = engine(&fs, &world, config());
    next.resume();
    let again = next.create(named("pg")).unwrap().id;
    let why = next.start(&again).unwrap_err();
    assert!(
        why.message.contains(&old[..12]) && why.message.contains("still runs"),
        "{why:?}"
    );
    let other = next.create(named("other")).unwrap().id;
    next.start(&other).unwrap();
    // It ends while the start waits.
    let ending = Arc::clone(&world);
    let ends = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(60));
        ending.exit(&old, 0);
    });
    next.start(&again).unwrap();
    ends.join().unwrap();
}

/// The same with a folder of the host's: that very one, one above it and one in it. On a Mac the guest says which it has; on
/// a Linux host nobody knows, so there a start with any folder waits.
#[test]
fn nothing_starts_on_the_folder_of_one_set_aside_that_still_runs() {
    use super::binds::{Dirs, bound};
    for hosted in [false, true] {
        let mut settings = config();
        settings.hosted = hosted;
        settings.data = settings.data.join(format!("folders-{hosted}"));
        let (fs, world) = (SimFs::new(), Arc::new(World::default()));
        let first = engine(&fs, &world, settings.clone());
        first.pull(IMAGE, None, &mut |_| {}).unwrap();
        let dirs = Dirs::new(&format!("aside-{hosted}"));
        let folder = dirs.dir("shop/pgdata");
        let within = dirs.dir("shop/pgdata/base");
        let (above, beside) = (dirs.dir("shop"), dirs.dir("other"));
        let old = bound(&first, "pg", std::slice::from_ref(&folder));
        first.start(&old).unwrap();
        drop(first);
        for ending in ["json", "run"] {
            let record = settings.state().join(format!("containers/{old}.{ending}"));
            let (file, _) = fs.open_or_create(&record).unwrap();
            file.set_len(0).unwrap();
        }
        world.state.lock().unwrap().deaf.push(old.clone());
        let next = engine(&fs, &world, settings);
        next.resume();
        for (name, source) in [("same", folder), ("above", above), ("within", within)] {
            let id = bound(&next, name, &[source]);
            let why = next.start(&id).map(|_| name).unwrap_err();
            assert!(why.message.contains("still runs"), "{name}: {why:?}");
        }
        let id = bound(&next, "beside", &[beside]);
        assert_eq!(next.start(&id).is_err(), hosted);
        let id = bound(&next, "none", &[]);
        next.start(&id).unwrap();
    }
}

fn refusal(fs: &SimFs) -> String {
    let vmm = Arc::new(FakeVmm(Arc::new(World::default())));
    let opened = Engine::open(config(), fs.clone(), vmm, Box::new(Registry::new("no")));
    opened.err().unwrap().to_string()
}

/// A newer engine's record read as damaged here, was moved aside, and that engine then found no container.
#[test]
fn a_whole_record_this_engine_does_not_understand_stops_the_start_and_stays() {
    let (fs, _world, first) = up();
    let newer = first.create(named("newer")).unwrap().id;
    let bad = first.create(named("bad")).unwrap().id;
    drop(first);
    let at = |id: &str| format!("containers/{id}.json");
    write(
        &fs,
        &at(&newer),
        b"{\"id\":\"x\",\"phase\":{\"of\":\"tomorrow\"}}",
    );
    write(&fs, &at(&bad), b"{");
    for file in [at(&newer), format!("containers/{newer}.run")] {
        write(
            &fs,
            &file,
            b"{\"id\":\"x\",\"phase\":{\"of\":\"tomorrow\"}}",
        );
        let why = refusal(&fs);
        assert!(why.contains(&newer) && why.contains("newer"), "{why}");
    }
    let state = config().state();
    assert_eq!(
        read_file(&fs, &state.join(at(&bad))).unwrap().unwrap(),
        b"{"
    );
    assert!(read_file(&fs, &state.join(at(&newer))).unwrap().is_some());
}

/// Every record at once is a fault of the disk or the folder. The way out that the message gives works.
#[test]
fn when_all_of_several_records_are_damaged_nothing_starts() {
    let (fs, world, first) = up();
    let ids = ["a", "b"].map(|name| first.create(named(&format!("db-{name}"))).unwrap().id);
    drop(first);
    let state = config().state();
    for id in &ids {
        write(&fs, &format!("containers/{id}.json"), b"\0\0\0");
        let _ = fs.remove_file(&state.join(format!("containers/{id}.run")));
    }
    let why = refusal(&fs);
    assert!(why.contains("all 2") && why.contains("damaged"), "{why}");
    doze_fs::fs::create_dirs_durably(&fs, &state.join("damaged")).unwrap();
    for id in &ids {
        let from = state.join(format!("containers/{id}.json"));
        assert!(read_file(&fs, &from).unwrap().is_some());
        fs.rename(&from, &state.join(format!("damaged/{id}.json")))
            .unwrap();
    }
    let next = engine(&fs, &world, config());
    assert_eq!(next.lock().needs.len(), 2);
}

/// What `DATA/FORMAT` says.
fn format(fs: &SimFs) -> String {
    let bytes = read_file(fs, &config().data.join("FORMAT")).unwrap();
    String::from_utf8(bytes.unwrap_or_default()).unwrap()
}

/// An engine of format 1 knows nothing of what is set aside, and deletes the files kept for it: it must not open the data,
/// from before the record is moved until the container is gone for good.
#[test]
fn data_with_a_container_set_aside_is_not_for_an_engine_before() {
    let (fs, world, first) = up();
    let bad = first.create(named("bad")).unwrap().id;
    first.create(named("good")).unwrap();
    drop(first);
    doze_fs::fs::write_durably(&fs, &config().data.join("FORMAT"), b"1\n").unwrap();
    drop(engine(&fs, &world, config()));
    assert_eq!(format(&fs), "1\n", "nothing is set aside");
    write(&fs, &format!("containers/{bad}.json"), b"{");
    let next = engine(&fs, &world, config());
    assert_eq!(format(&fs), "2\n");
    next.remove(&bad, false, false).unwrap();
    drop(next);
    drop(engine(&fs, &world, config()));
    assert_eq!(format(&fs), "1\n", "the start after it is gone");
    // One that a person moved there, as the refusal of a wholly damaged folder says.
    let kept = config().state().join("damaged").join(format!("{bad}.json"));
    doze_fs::fs::write_durably(&fs, &kept, b"{").unwrap();
    let next = engine(&fs, &world, config());
    assert_eq!(format(&fs), "2\n");
    // A volume that is a folder keeps it so by itself.
    let folder = [("type", "none"), ("o", "bind"), ("device", "/private/tmp")];
    let folder = folder.map(|(k, v)| (k.to_owned(), v.to_owned())).into();
    next.volume_create(Some("folder".into()), Default::default(), folder)
        .unwrap();
    fs.remove_file(&kept).unwrap();
    drop(next);
    let next = engine(&fs, &world, config());
    assert_eq!(format(&fs), "2\n");
    next.volume_remove("folder").unwrap();
    drop(next);
    drop(engine(&fs, &world, config()));
    assert_eq!(format(&fs), "1\n");
}

/// The engine dies at any moment of setting one aside.
#[test]
fn the_format_is_raised_before_a_record_is_moved() {
    let mut moved = 0;
    for after in 0..30 {
        let (fs, _world, first) = up();
        let bad = first.create(named("bad")).unwrap().id;
        first.create(named("good")).unwrap();
        drop(first);
        write(&fs, &format!("containers/{bad}.json"), b"{");
        fs.halt_after(after);
        let _ = Store::open(fs.clone(), &config().state());
        let fs = fs.process_restart();
        let kept = config().state().join("damaged").join(format!("{bad}.json"));
        if read_file(&fs, &kept).unwrap().is_some() {
            moved += 1;
            assert_eq!(format(&fs), "2\n", "killed after {after} operations");
        }
    }
    assert!(moved > 0);
}
