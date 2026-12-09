//! The largest layer converted while it downloads (`engine::convert::Streams`): the same images as converting
//! after the download, nothing used of an attempt that failed or of bytes that do not match their digest, nothing
//! staged left behind.

use std::collections::BTreeMap;
use std::io::{self, Read, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use doze_fs::sim::SimFs;
use doze_oci::{Digest, Error, HttpRequest, HttpResponse, Transport};

use crate::config::Config;
use crate::engine::Engine;
use crate::engine::STREAMED;
use crate::state::images::STAGING;
use crate::testkit::{World, config, eventually};

const IMAGE: &str = "registry.test/two:1";

fn entry(
    builder: &mut tar::Builder<Vec<u8>>,
    path: &str,
    dir: bool,
    mode: u32,
    uid: u64,
    data: &[u8],
) {
    let mut header = tar::Header::new_ustar();
    header.set_entry_type(if dir {
        tar::EntryType::Directory
    } else {
        tar::EntryType::Regular
    });
    header.set_mode(mode);
    header.set_uid(uid);
    header.set_gid(uid);
    header.set_mtime(1_700_000_000);
    header.set_size(data.len() as u64);
    builder.append_data(&mut header, path, data).unwrap();
}

fn gzip(bytes: &[u8]) -> Vec<u8> {
    let mut out = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    out.write_all(bytes).unwrap();
    out.finish().unwrap()
}

/// Two gzip layers: the lower one has directories with their own owners and modes; the upper, larger one puts
/// files under them without naming them (so its image takes their metadata from the lower layer), a whiteout, and
/// a few hundred files of contents that do not compress.
fn layers() -> (Vec<u8>, Vec<u8>, Vec<u8>, Vec<u8>) {
    let mut lower = tar::Builder::new(Vec::new());
    entry(&mut lower, "opt/", true, 0o750, 7, b"");
    entry(&mut lower, "opt/app/", true, 0o2775, 1000, b"");
    entry(&mut lower, "etc/", true, 0o755, 0, b"");
    entry(&mut lower, "etc/gone", false, 0o644, 0, b"bye");
    let lower = lower.into_inner().unwrap();
    let mut upper = tar::Builder::new(Vec::new());
    let mut seed = 0x9e37_79b9_u32;
    for n in 0..300 {
        let data: Vec<u8> = (0..(n * 37 % 9000 + 100))
            .map(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                seed as u8
            })
            .collect();
        entry(
            &mut upper,
            &format!("opt/app/lib/f{n}"),
            false,
            0o644,
            1000,
            &data,
        );
    }
    entry(&mut upper, "etc/.wh.gone", false, 0o644, 0, b"");
    let upper = upper.into_inner().unwrap();
    (gzip(&lower), lower, gzip(&upper), upper)
}

/// A registry with the two-layer image; it can cut the first download of the upper layer short, or serve it wrong.
struct TwoLayers {
    documents: BTreeMap<String, Vec<u8>>,
    upper_url: String,
    cut_first: AtomicUsize,
    corrupt: bool,
}

impl TwoLayers {
    fn new(cut_first: bool, corrupt: bool) -> Self {
        let (lower_gz, lower, upper_gz, upper) = layers();
        let config = format!(
            r#"{{"architecture":"arm64","os":"linux","config":{{"Cmd":["/bin/true"]}},"rootfs":{{"type":"layers","diff_ids":["{}","{}"]}}}}"#,
            Digest::of(&lower),
            Digest::of(&upper)
        )
        .into_bytes();
        let manifest = format!(
            r#"{{"schemaVersion":2,"mediaType":"application/vnd.oci.image.manifest.v1+json","config":{{"mediaType":"application/vnd.oci.image.config.v1+json","digest":"{}","size":{}}},"layers":[{{"mediaType":"application/vnd.oci.image.layer.v1.tar+gzip","digest":"{}","size":{}}},{{"mediaType":"application/vnd.oci.image.layer.v1.tar+gzip","digest":"{}","size":{}}}]}}"#,
            Digest::of(&config),
            config.len(),
            Digest::of(&lower_gz),
            lower_gz.len(),
            Digest::of(&upper_gz),
            upper_gz.len()
        )
        .into_bytes();
        let base = "https://registry.test/v2/two";
        let upper_url = format!("{base}/blobs/{}", Digest::of(&upper_gz));
        let mut documents = BTreeMap::new();
        documents.insert(format!("{base}/manifests/1"), manifest);
        documents.insert(format!("{base}/blobs/{}", Digest::of(&config)), config);
        documents.insert(format!("{base}/blobs/{}", Digest::of(&lower_gz)), lower_gz);
        documents.insert(upper_url.clone(), upper_gz);
        Self {
            documents,
            upper_url,
            cut_first: AtomicUsize::new(usize::from(cut_first)),
            corrupt,
        }
    }
}

/// Half of a body, then a connection reset.
struct CutShort(io::Cursor<Vec<u8>>);

impl Read for CutShort {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.0.read(buf)?;
        if n == 0 {
            return Err(io::Error::from(io::ErrorKind::ConnectionReset));
        }
        Ok(n)
    }
}

impl Transport for TwoLayers {
    fn send(&self, request: &HttpRequest) -> Result<HttpResponse, Error> {
        let Some(bytes) = self.documents.get(&request.url) else {
            return Ok(HttpResponse {
                status: 404,
                headers: Vec::new(),
                body: Box::new(io::empty()),
            });
        };
        let mut bytes = bytes.clone();
        let mut headers = vec![("Content-Length".to_owned(), bytes.len().to_string())];
        if request.url.contains("/manifests/") {
            headers.push((
                "Content-Type".into(),
                "application/vnd.oci.image.manifest.v1+json".into(),
            ));
        }
        let body: Box<dyn Read> = if request.url == self.upper_url && self.corrupt {
            let at = bytes.len() * 3 / 4;
            bytes[at] ^= 0x55;
            Box::new(io::Cursor::new(bytes))
        } else if request.url == self.upper_url
            && self
                .cut_first
                .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
                .is_ok()
        {
            bytes.truncate(bytes.len() / 2);
            Box::new(CutShort(io::Cursor::new(bytes)))
        } else {
            Box::new(io::Cursor::new(bytes))
        };
        Ok(HttpResponse {
            status: 200,
            headers,
            body,
        })
    }
}

/// The disk, the engine, and the pulled image's layer files (or why the pull failed).
type Pulled = (SimFs, Arc<Engine<SimFs>>, Result<Vec<Vec<u8>>, String>);

fn pull_with(registry: TwoLayers, stream_min_bytes: u64) -> Pulled {
    let fs = SimFs::new();
    let world = Arc::new(World::default());
    let config = Config {
        stream_min_bytes,
        ..config()
    };
    let layers_dir = config.layers();
    let engine = Engine::open(
        config,
        fs.clone(),
        Arc::new(crate::testkit::FakeVmm(Arc::clone(&world))),
        Box::new(registry),
    )
    .unwrap();
    let pulled = engine
        .pull(IMAGE, None, &mut |_| {})
        .map_err(|f| f.message)
        .map(|image| {
            image
                .layers
                .iter()
                .map(|l| fs.contents(&layers_dir.join(&l.file)).unwrap())
                .collect()
        });
    (fs, engine, pulled)
}

/// The tests that pull with streaming on, one at a time: `STREAMED` counts for the whole process, and a layer
/// another test streamed between a test's reading of it and its check made that check fail (seen in a full run).
fn one_at_a_time() -> std::sync::MutexGuard<'static, ()> {
    static STREAMING: std::sync::Mutex<()> = std::sync::Mutex::new(());
    STREAMING
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn staged_left(fs: &SimFs) -> Vec<String> {
    fs.names(&config().layers())
        .into_iter()
        .filter(|n| n.starts_with(STAGING))
        .collect()
}

#[test]
fn a_layer_converted_while_it_downloads_is_the_image_converted_after() {
    let _one = one_at_a_time();
    let before = STREAMED.load(Ordering::Relaxed);
    let (_, _, after_download) = pull_with(TwoLayers::new(false, false), u64::MAX);
    assert_eq!(
        STREAMED.load(Ordering::Relaxed),
        before,
        "u64::MAX: nothing streamed"
    );
    let (fs, engine, streamed) = pull_with(TwoLayers::new(false, false), 0);
    assert!(
        STREAMED.load(Ordering::Relaxed) > before,
        "the larger layer came converted from its download"
    );
    let (after_download, streamed) = (after_download.unwrap(), streamed.unwrap());
    assert_eq!(streamed.len(), 2);
    assert_eq!(
        streamed, after_download,
        "byte for byte, the lower layer's directory metadata included"
    );
    assert!(staged_left(&fs).is_empty());
    assert_eq!(engine.images().len(), 1);
}

#[test]
fn a_download_cut_short_is_tried_again_and_nothing_of_the_cut_one_is_used() {
    let _one = one_at_a_time();
    let (_, _, whole) = pull_with(TwoLayers::new(false, false), u64::MAX);
    let (fs, _, cut) = pull_with(TwoLayers::new(true, false), 0);
    assert_eq!(cut.unwrap(), whole.unwrap());
    eventually("the cut attempt's staged image is removed", || {
        staged_left(&fs).is_empty()
    });
}

#[test]
fn bytes_that_do_not_match_their_digest_give_no_image_and_leave_nothing() {
    let _one = one_at_a_time();
    let (fs, engine, pulled) = pull_with(TwoLayers::new(false, true), 0);
    let message = pulled.unwrap_err();
    assert!(
        message.contains("digest") || message.contains("sha256"),
        "{message}"
    );
    assert!(engine.images().is_empty());
    eventually("no staged image is left", || staged_left(&fs).is_empty());
    let images = fs
        .names(&config().layers())
        .into_iter()
        .filter(|n| n.ends_with(".erofs"))
        .count();
    assert!(
        images <= 1,
        "at most the lower layer's image, converted before the upper one failed: {images}"
    );
}
