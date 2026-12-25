//! What nothing needs any more is thrown away, whatever left it: a pull that did not end, an engine killed before it
//! collected, a full disk, a build that came to nothing. And what is on its way in is not.

use std::sync::Arc;

use doze_fs::sim::{Failure, Op, SimFs};

use super::life::up;
use crate::state::images::{STAGING, dirs_file};
use crate::testkit::{IMAGE, World, config, engine};

fn blobs(fs: &SimFs) -> usize {
    fs.names(&config().store().join("blobs/sha256")).len()
}

fn layers(fs: &SimFs) -> Vec<String> {
    fs.names(&config().layers())
}

/// The engine is killed with a collection owed to a writer: no image names the files, and no removal is left to
/// collect them. A clean does.
#[test]
fn a_clean_collects_what_a_killed_engine_or_an_ended_pull_left() {
    let (fs, _world, first) = up();
    let writer = first.writing();
    first.remove_image(IMAGE, false).unwrap();
    assert!(
        blobs(&fs) > 0 && !layers(&fs).is_empty(),
        "kept for the writer"
    );
    let killed = fs.process_restart();
    drop(writer);
    let next = engine(&killed, &Arc::new(World::default()), config());
    next.reclaim_disk(true, false).unwrap();
    assert!(blobs(&killed) > 0, "a dry run takes nothing");
    next.reclaim_disk(false, false).unwrap();
    assert_eq!((blobs(&killed), layers(&killed)), (0, Vec::new()));
}

/// A collection cut short can take a layer's directory index and leave its image. The layer is then converted again:
/// taken as it is, every image with another layer over it would fail, with nothing to remove that would mend it.
#[test]
fn a_converted_layer_without_its_directory_index_is_converted_again() {
    let (fs, _world, engine) = up();
    let old = engine.image(IMAGE).unwrap().layers[0].clone();
    engine.lock().store.images.clear();
    let dirs = config().layers().join(dirs_file(&old.chain));
    doze_fs::fs::Fs::remove_file(&fs, &dirs).unwrap();
    let new = engine.pull(IMAGE, None, &mut |_| {}).unwrap();
    assert_eq!(new.layers[0].chain, old.chain);
    assert!(fs.contents(&dirs).is_some());
}

/// Every write of a pull fails in turn: what was being converted does not stay under its working name.
#[test]
fn a_pull_that_the_disk_stopped_leaves_no_half_converted_layer() {
    for op in [Op::Write, Op::Create, Op::Rename, Op::DirSync, Op::Fsync] {
        for nth in 1..60 {
            let fs = SimFs::new();
            let engine = engine(&fs, &Arc::new(World::default()), config());
            fs.fail(op, nth, Failure::Full);
            let failed = engine.pull(IMAGE, None, &mut |_| {}).is_err();
            fs.clear_faults();
            let staged: Vec<String> = layers(&fs)
                .into_iter()
                .filter(|n| n.starts_with(STAGING))
                .collect();
            assert!(
                staged.is_empty(),
                "{op:?} {nth} (failed: {failed}): {staged:?}"
            );
        }
    }
}

/// A container is made of an image that is removed while its request is worked out: there is no such image then, not a
/// container that can never start.
#[test]
fn a_container_is_not_made_of_an_image_removed_meanwhile() {
    let (_fs, _world, engine) = up();
    // Somebody writes, so that the removed image's files are there still; and a create reads the settings between its
    // two looks at the images.
    let _writer = engine.writing();
    let settings = engine.settings.lock().unwrap();
    let maker = Arc::clone(&engine);
    let made = std::thread::spawn(move || {
        maker.create(crate::engine::CreateSpec {
            image: IMAGE.into(),
            ..crate::engine::CreateSpec::default()
        })
    });
    std::thread::sleep(std::time::Duration::from_millis(50));
    engine.remove_image(IMAGE, false).unwrap();
    drop(settings);
    let fault = crate::testkit::joined(made, "the create").unwrap_err();
    assert_eq!(fault.message, format!("No such image: {IMAGE}"));
}
