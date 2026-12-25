//! A bound folder or file that is taken away on the Mac and made again, as `git switch` and editors do, while the VM
//! stays up. The device goes on showing the one that was there first (`testkit/shares.rs`), so a start has to
//! have the new one shown, and a container that runs has to say what it lost.

use std::path::Path;
use std::sync::Arc;

use doze_containers_proto::ErrorCode;
use doze_fs::sim::SimFs;

use super::binds::{Dirs, bound, device};
use super::life::{log_text, up};
use crate::engine::Engine;
use crate::testkit::{World, config, eventually};

/// Takes `dir` away, keeping it beside (so that its inode is not given again), and makes it anew.
fn remake(dir: &str) {
    let mut n = 0;
    while Path::new(&format!("{dir}.{n}")).exists() {
        n += 1;
    }
    std::fs::rename(dir, format!("{dir}.{n}")).unwrap();
    std::fs::create_dir(dir).unwrap();
}

fn slept(engine: &Engine<SimFs>, id: &str) -> bool {
    engine.inspect(id).unwrap().asleep
}

/// The binds of `id`'s run that its log says were replaced.
fn told(engine: &Engine<SimFs>, id: &str) -> usize {
    log_text(engine, id)
        .matches("taken away or replaced")
        .count()
}

fn running(name: &str, sources: &[String]) -> (Arc<World>, Arc<Engine<SimFs>>, String) {
    let (_fs, world, engine) = up();
    let id = bound(&engine, name, sources);
    engine.start(&id).unwrap();
    (world, engine, id)
}

#[test]
fn a_folder_made_again_while_its_container_is_stopped_is_bound_at_every_next_start() {
    let dirs = Dirs::new("remade-stopped");
    let app = dirs.dir("app");
    let (world, engine, id) = running("web", std::slice::from_ref(&app));
    for _ in 0..3 {
        engine.stop(&id, Some(1)).unwrap();
        remake(&app);
        engine.start(&id).unwrap();
    }
    assert_eq!(device(&world).0, [app], "the old ones are not shown");
    assert_eq!(told(&engine, &id), 0);
}

#[test]
fn a_folder_made_again_while_its_container_sleeps_is_bound_by_the_wake() {
    let dirs = Dirs::new("remade-asleep");
    let app = dirs.dir("app");
    let (_world, engine, id) = running("web", std::slice::from_ref(&app));
    engine.sleep_now(&id).unwrap();
    remake(&app);
    engine.start(&id).unwrap();
    assert!(!slept(&engine, &id));
}

/// What runs keeps the folder it was started with, as under Docker; its log says so once, and a restart has the
/// new one, though a neighbour still runs from the old one.
#[test]
fn a_running_container_says_once_that_its_folder_was_replaced_and_a_restart_has_the_new_one() {
    let dirs = Dirs::new("remade-running");
    let app = dirs.dir("app");
    let (_world, engine, web) = running("web", std::slice::from_ref(&app));
    let worker = bound(&engine, "worker", std::slice::from_ref(&app));
    engine.start(&worker).unwrap();
    remake(&app);
    for id in [&web, &worker] {
        eventually("its log says so", || told(&engine, id) == 1);
    }
    let said = log_text(&engine, &web);
    assert!(
        said.contains(&app) && said.contains("Restart the container"),
        "{said}"
    );
    // More changes under the new one say nothing more.
    std::fs::write(format!("{app}/f"), "x").unwrap();
    engine.look_for_replaced();
    assert_eq!(told(&engine, &web), 1);

    engine.stop(&web, Some(1)).unwrap();
    engine.start(&web).unwrap();
    engine.look_for_replaced();
    assert_eq!(told(&engine, &web), 1, "this run has the new one");
    // The one that runs on is told no more, and its own restart is as good.
    engine.stop(&worker, Some(1)).unwrap();
    engine.start(&worker).unwrap();
}

/// A container frozen for being idle would be thawed with a dead folder: it is put to sleep, and wakes with the
/// new one.
#[test]
fn a_dozing_containers_folder_made_again_puts_it_to_sleep_and_its_wake_has_the_new_one() {
    let dirs = Dirs::new("remade-dozing");
    let app = dirs.dir("app");
    let (_world, engine, id) = running("web", std::slice::from_ref(&app));
    let agent = engine.lock().agent.clone().unwrap();
    engine.freeze_idle(&id, &agent);
    remake(&app);
    engine.look_for_replaced();
    eventually("it is put to sleep", || slept(&engine, &id));
    assert_eq!(told(&engine, &id), 0, "there is nothing to do about it");
    engine.start(&id).unwrap();
}

#[test]
fn a_folder_whose_parent_was_made_again_is_bound_at_the_next_start() {
    let dirs = Dirs::new("remade-parent");
    let (parent, app) = (dirs.dir("p"), dirs.dir("p/app"));
    let (world, engine, id) = running("web", std::slice::from_ref(&app));
    engine.stop(&id, Some(1)).unwrap();
    remake(&parent);
    std::fs::create_dir(&app).unwrap();
    engine.start(&id).unwrap();
    // And when it is the parent that is shared.
    let whole = bound(
        &engine,
        "whole",
        &[parent.clone(), format!("{parent}/late")],
    );
    engine.start(&whole).unwrap();
    engine.stop(&whole, Some(1)).unwrap();
    remake(&parent);
    std::fs::create_dir(format!("{parent}/late")).unwrap();
    engine.start(&whole).unwrap();
    assert!(device(&world).0.contains(&parent));
}

/// A folder that became a file is shared through the folder that holds it, as any file is.
#[test]
fn a_folder_replaced_by_a_file_is_bound_as_a_file() {
    let dirs = Dirs::new("remade-file");
    let conf = dirs.dir("p/conf");
    let (world, engine, id) = running("web", std::slice::from_ref(&conf));
    std::fs::remove_dir(&conf).unwrap();
    std::fs::write(&conf, "a file now").unwrap();
    // While something runs from the folder, the start says what is in the way.
    let next = bound(&engine, "next", std::slice::from_ref(&conf));
    let fault = engine.start(&next).unwrap_err();
    assert_eq!(fault.code, ErrorCode::Conflict);
    assert_eq!(
        fault.message,
        format!(
            "{conf} was taken away or replaced on the Mac while a container was using it: stop web, then start this one again"
        )
    );
    engine.stop(&id, Some(1)).unwrap();
    engine.start(&next).unwrap();
    engine.start(&id).unwrap();
    assert_eq!(device(&world).0, [dirs.dir("p")]);
    // And a folder again.
    engine.stop(&id, Some(1)).unwrap();
    std::fs::remove_file(&conf).unwrap();
    std::fs::create_dir(&conf).unwrap();
    engine.start(&id).unwrap();
}

#[test]
fn a_folder_gone_for_good_fails_each_start_by_name_until_it_is_back() {
    let dirs = Dirs::new("remade-gone");
    let app = dirs.dir("app");
    let (_world, engine, id) = running("web", std::slice::from_ref(&app));
    std::fs::remove_dir(&app).unwrap();
    eventually("the log says so", || told(&engine, &id) == 1);
    engine.stop(&id, Some(1)).unwrap();
    for _ in 0..2 {
        let fault = engine.start(&id).unwrap_err();
        assert_eq!(
            fault.message,
            format!(
                "invalid mount config for type \"bind\": bind source path does not exist: {app}"
            )
        );
    }
    assert!(!Path::new(&app).exists(), "nothing is made in its place");
    dirs.dir("app");
    engine.start(&id).unwrap();
}

/// Editors and git save a file by renaming a new one over it. The file is found by its name in the folder that
/// holds it, so a start has the new one; a run that has the old one says so, and how to see each save.
#[test]
fn a_file_replaced_by_a_rename_is_told_and_is_bound_at_the_next_start() {
    let dirs = Dirs::new("remade-rename");
    let (dir, file) = (
        dirs.dir("etc"),
        format!("{}/etc/app.conf", dirs.0.display()),
    );
    std::fs::write(&file, "one").unwrap();
    let (world, engine, id) = running("web", std::slice::from_ref(&file));
    // Written in place it is the same file.
    std::fs::write(&file, "two").unwrap();
    engine.look_for_replaced();
    assert_eq!(told(&engine, &id), 0);
    std::fs::write(format!("{dir}/new"), "three").unwrap();
    std::fs::rename(format!("{dir}/new"), &file).unwrap();
    eventually("its log says so", || told(&engine, &id) == 1);
    assert!(log_text(&engine, &id).contains("bind its folder to see each save"));
    engine.stop(&id, Some(1)).unwrap();
    let sets = world.state.lock().unwrap().shares.sets;
    engine.start(&id).unwrap();
    assert_eq!(
        world.state.lock().unwrap().shares.sets,
        sets,
        "its folder is the same"
    );
}

/// The daemon that takes a VM over knows from the names which folders it shows, and sees one that was made again
/// while there was no daemon.
#[test]
fn a_daemon_that_comes_back_shares_a_folder_made_again_meanwhile() {
    let (fs, world, engine) = up();
    let dirs = Dirs::new("remade-back");
    let app = dirs.dir("app");
    let web = bound(&engine, "web", std::slice::from_ref(&app));
    engine.start(&web).unwrap();
    engine.hand_over();
    crate::agent::Agent::close(&*engine.agent().unwrap());
    drop(engine);
    remake(&app);
    let engine = crate::testkit::engine(&fs.process_restart(), &world, config());
    let next = bound(&engine, "next", std::slice::from_ref(&app));
    engine.start(&next).unwrap();
    engine.look_for_replaced();
    assert_eq!((told(&engine, &web), told(&engine, &next)), (1, 0));
}

/// In a VM taken over from an engine before 0.1.11 the agent keeps a folder's first name while any container it
/// holds binds it: the start says what to do.
#[test]
fn an_older_agent_that_will_not_let_go_of_a_folder_is_explained() {
    let dirs = Dirs::new("remade-old-agent");
    let app = dirs.dir("app");
    let (world, engine, id) = running("web", std::slice::from_ref(&app));
    world.state.lock().unwrap().shares.old_agent = true;
    let next = bound(&engine, "next", std::slice::from_ref(&app));
    remake(&app);
    let said = |fault: doze_containers_proto::Fault| fault.message;
    assert!(said(engine.start(&next).unwrap_err()).contains("stop web, then start"));
    engine.stop(&id, Some(1)).unwrap();
    assert!(said(engine.start(&next).unwrap_err()).contains("stop the engine, then start"));
    engine.stop_engine().unwrap();
    engine.start(&next).unwrap();
}

/// The folder is replaced between the look at it and the helper's open of it (a `git switch` as the start runs): the
/// name would say one folder and show another. The start looks again and binds the one that is there.
#[test]
fn a_folder_made_again_in_the_middle_of_a_start_is_the_one_bound() {
    let dirs = Dirs::new("remade-midway");
    let app = dirs.dir("app");
    let (_fs, world, engine) = up();
    let id = bound(&engine, "web", std::slice::from_ref(&app));
    let again = app.clone();
    world.state.lock().unwrap().at_binds = Some(Box::new(move || remake(&again)));
    engine.start(&id).unwrap();
    let shares = engine.lock().shares.clone();
    let inode = std::os::unix::fs::MetadataExt::ino(&std::fs::metadata(&app).unwrap());
    let name = shares.get(&app).unwrap();
    assert!(
        name.ends_with(&format!("-{inode:x}")),
        "{name} is for what it shows"
    );
    engine.look_for_replaced();
    assert_eq!(told(&engine, &id), 0);
}

/// A link put in the folder's place in that moment leads the helper out of what the container was given: the start
/// is refused, and the device is left without it.
#[test]
fn a_link_put_in_a_folders_place_in_the_middle_of_a_start_shows_nothing_of_where_it_leads() {
    let dirs = Dirs::new("remade-link");
    let (app, other) = (dirs.dir("app"), dirs.dir("other"));
    let (_fs, world, engine) = up();
    let id = bound(&engine, "web", std::slice::from_ref(&app));
    let (at, to) = (app.clone(), other.clone());
    world.state.lock().unwrap().at_binds = Some(Box::new(move || {
        std::fs::remove_dir(&at).unwrap();
        std::os::unix::fs::symlink(&to, &at).unwrap();
    }));
    let fault = engine.start(&id).unwrap_err();
    assert!(
        fault.message.contains("is now a link to"),
        "{}",
        fault.message
    );
    assert!(device(&world).0.is_empty(), "{:?}", device(&world));
}
