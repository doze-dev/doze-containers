//! How far a pull is while a layer comes in (`engine/images/counted.rs`): one large layer is most of an image, and a
//! pull that says nothing until it is whole looks frozen.

use std::io::Read;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use doze_containers_proto::control::{EventKind, PullProgress};
use doze_fs::sim::SimFs;
use doze_oci::{Digest, Error, HttpRequest, HttpResponse, Transport};

use super::pulls::{Client, Shelves, Way, layer, pull};
use crate::engine::{Engine, LayerStep, PullEvent};
use crate::testkit::{FakeVmm, World, config, eventually};

/// Sends the half of one blob, a little more after a while, and the rest once it is let go.
struct Slow {
    way: Way,
    blob: String,
    go: Arc<(Mutex<bool>, Condvar)>,
}

struct Body {
    bytes: Vec<u8>,
    at: usize,
    go: Arc<(Mutex<bool>, Condvar)>,
}

/// What of the blob is there before it is let go.
fn before(len: usize) -> usize {
    len / 2 + 1
}

impl Read for Body {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let half = self.bytes.len() / 2;
        let end = if self.at < half {
            half
        } else if self.at == half {
            std::thread::sleep(Duration::from_millis(600));
            before(self.bytes.len())
        } else {
            let (gone, woken) = &*self.go;
            drop(woken.wait_while(gone.lock().unwrap(), |go| !*go).unwrap());
            self.bytes.len()
        };
        let n = (&self.bytes[self.at..end]).read(buf)?;
        self.at += n;
        Ok(n)
    }
}

impl Transport for Slow {
    fn send(&self, request: &HttpRequest) -> Result<HttpResponse, Error> {
        let mut answer = self.way.send(request)?;
        if request.url.contains(&self.blob) {
            let mut bytes = Vec::new();
            answer.body.read_to_end(&mut bytes).unwrap();
            answer.body = Box::new(Body {
                bytes,
                at: 0,
                go: Arc::clone(&self.go),
            });
        }
        Ok(answer)
    }
}

/// The last count of `blob` a client was told while it came in.
fn count(client: &Client, blob: &Digest) -> Option<(u64, u64)> {
    let steps = client.steps.lock().unwrap();
    steps.iter().rev().find_map(|s| match s {
        PullEvent::Layer {
            digest,
            state: LayerStep::Fetching,
            done,
            size,
        } if digest == blob => Some((*done, *size)),
        _ => None,
    })
}

#[test]
fn a_layer_is_told_while_it_comes_in_to_everyone_and_not_kept_in_the_log() {
    let shelves = Shelves::with(&["r.test/a"]);
    let (blob, size) = (Digest::of(&layer("a")), layer("a").len());
    let there = (before(size) as u64, size as u64);
    let go = Arc::new((Mutex::new(false), Condvar::new()));
    let slow = Slow {
        way: Way(shelves),
        blob: blob.to_string(),
        go: Arc::clone(&go),
    };
    let vmm = Arc::new(FakeVmm(Arc::new(World::default())));
    let engine = Engine::open(config(), SimFs::new(), vmm, Box::new(slow)).unwrap();
    let (_, live) = engine.subscribe(None);
    let first = pull(&engine, "r.test/a");
    eventually("told how far it is", || count(&first, &blob) == Some(there));
    // Who comes later is told where it is now.
    let second = pull(&engine, "r.test/a");
    eventually("the second too", || count(&second, &blob) == Some(there));
    // Whoever listens to the events is told as well, under the number of the last event there was: a reader that
    // resumes from what it has seen misses nothing and reads nothing twice.
    let (mut last, mut told) = (0, false);
    for event in live.try_iter() {
        let kind = crate::control::event_of(&engine, &event).map(|e| e.kind);
        match kind {
            Some(EventKind::Pull(PullProgress::Layer {
                digest,
                state,
                done_bytes: done @ 1..,
                ..
            })) if state == "fetching" => {
                // The step that says a layer has begun is an event of its own, with a number of its own, and a count
                // from the thread that reads the bytes can be ahead of it: then it has bytes too.
                assert!(event.seq >= last);
                last = event.seq;
                told |= digest == blob && done == there.0;
            }
            _ => {
                assert!(event.seq > last);
                last = event.seq;
            }
        }
    }
    assert!(told);
    let kept = engine.subscribe(Some(0)).0;
    assert!(kept.windows(2).all(|two| two[0].seq < two[1].seq));
    *go.0.lock().unwrap() = true;
    go.1.notify_all();
    for client in [first, second] {
        let steps = Arc::clone(&client.steps);
        client.end().unwrap();
        // With the layers done, their sizes are the image's.
        let done: u64 = steps
            .lock()
            .unwrap()
            .iter()
            .filter_map(|s| match s {
                PullEvent::Layer {
                    state: LayerStep::Done,
                    done,
                    ..
                } => Some(*done),
                _ => None,
            })
            .sum();
        assert_eq!(done as usize, size + layer("shared").len());
    }
}

/// Docker's line has the bytes that are here and the layer's size: what its bar is drawn from.
#[test]
fn dockers_line_has_the_bytes_that_are_here() {
    let line = crate::docker::pull_line(&PullEvent::Layer {
        digest: Digest::of(b"a"),
        state: LayerStep::Fetching,
        done: 3,
        size: 9,
    });
    let line = String::from_utf8(line.unwrap().to_line()).unwrap();
    assert!(line.contains(r#""current":3,"total":9"#), "{line}");
}
