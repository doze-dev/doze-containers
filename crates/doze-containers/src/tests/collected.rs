//! What nothing needs any more is thrown away, whatever left it: a pull that did not end, an engine killed before it
//! collected, a full disk, a build that came to nothing. And what is on its way in is not.

use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::Arc;

use doze_fs::sim::{Failure, Op, SimFs};
use doze_oci::Digest;

use super::life::up;
use crate::engine::Engine;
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

/// The builder's connection: one request, whose last byte is read only after `then` has run.
struct Slow {
    bytes: Vec<u8>,
    at: usize,
    then: Option<Box<dyn FnOnce() + Send>>,
}

impl crate::docker::http::Stream for Slow {}

impl Read for Slow {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let last = self.bytes.len() - 1;
        if self.at == last
            && let Some(then) = self.then.take()
        {
            then();
        }
        let until = if self.at < last {
            last
        } else {
            self.bytes.len()
        };
        let n = buf.len().min(until - self.at);
        buf[..n].copy_from_slice(&self.bytes[self.at..self.at + n]);
        self.at += n;
        Ok(n)
    }
}

impl Write for Slow {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        Ok(data.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// The builder sends `blob` to the repository of build `id`.
fn push(engine: &Arc<Engine<SimFs>>, id: &str, blob: &[u8], then: Box<dyn FnOnce() + Send>) {
    let digest = Digest::of(blob);
    let head = format!(
        "POST /v2/doze-build/{id}/blobs/uploads/?digest={digest} HTTP/1.1\r\nHost: x\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        blob.len()
    );
    let bytes = [head.as_bytes(), blob].concat();
    let stream = Slow {
        bytes,
        at: 0,
        then: Some(then),
    };
    crate::build::kit::registry::connection(engine, stream).unwrap();
    assert!(engine.blobs().size(&digest).unwrap().is_some());
}

/// A layer the builder pushes is stored before its repository links it: a removal in between must not collect.
#[test]
fn a_layer_the_builder_is_pushing_counts_as_being_written() {
    let (fs, _world, engine) = up();
    let remover = Arc::clone(&engine);
    let seen = fs.clone();
    let then = move || {
        remover.remove_image(IMAGE, false).unwrap();
        assert!(
            !layers(&seen).is_empty(),
            "nothing is collected during the push"
        );
    };
    push(&engine, "ab12", b"a layer", Box::new(then));
    assert!(layers(&fs).is_empty(), "the push's end collects");
    assert_eq!(blobs(&fs), 1);
}

/// What a build pushed is held by its repository alone until it is imported. A build that ends without an import, or
/// whose engine was killed, has nobody to take the repository away.
#[test]
fn what_a_build_pushed_that_was_never_imported_goes_with_the_next_engine() {
    let (fs, _world, first) = up();
    push(&first, "ab12", b"a layer", Box::new(|| ()));
    first.remove_image(IMAGE, false).unwrap();
    assert_eq!(blobs(&fs), 1);
    let killed = fs.process_restart();
    let next = engine(&killed, &Arc::new(World::default()), config());
    let repos: PathBuf = config().store().join("repos");
    assert!(killed.names(&repos).is_empty());
    next.reclaim_disk(false, false).unwrap();
    assert_eq!(blobs(&killed), 0);
}
