//! The classic builder on the engine with the fake agent: steps, the images they make, the cache.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing, clippy::panic)]

use std::sync::Arc;

use doze_containers_proto::guest::ChangeKind;
use doze_fs::sim::SimFs;
use serde_json::Value;

use super::builder::Request;
use crate::engine::Engine;
use crate::testkit::{IMAGE, World, config, engine};

fn up() -> (Arc<World>, Arc<Engine<SimFs>>) {
    let (fs, world) = (SimFs::new(), Arc::new(World::default()));
    let engine = engine(&fs, &world, config());
    engine.pull(IMAGE, None, &mut |_| {}).unwrap();
    {
        let mut state = world.state.lock().unwrap();
        // Every RUN ends at once, having made one file.
        state.ends_at_once = true;
        state.writable = vec![("/made-by-run".into(), ChangeKind::Added, Some(b"run\n".to_vec()))];
    }
    (world, engine)
}

fn context(files: &[(&str, &[u8], u32)]) -> Vec<u8> {
    let mut out = tar::Builder::new(Vec::new());
    for (name, data, mode) in files {
        let mut header = tar::Header::new_gnu();
        header.set_size(data.len() as u64);
        header.set_mode(*mode);
        header.set_mtime(1_700_000_000);
        header.set_entry_type(tar::EntryType::Regular);
        out.append_data(&mut header, name, *data).unwrap();
    }
    out.into_inner().unwrap()
}

const DOCKERFILE: &str = r#"ARG BASE=registry.test/app:1
FROM $BASE AS base
ARG V=1
ENV A=$V B="two words"
WORKDIR /app
COPY src/ ./src/
RUN make
LABEL l=x
EXPOSE 80 53/udp
VOLUME /data
USER 1000
HEALTHCHECK --interval=5s CMD probe
CMD ["run"]
FROM scratch
COPY --from=base /app/src/f.txt /f.txt
COPY --chown=5:6 --chmod=600 one.txt /one
ENTRYPOINT ["/f"]
"#;

fn files() -> Vec<u8> {
    context(&[
        ("Dockerfile", DOCKERFILE.as_bytes(), 0o644),
        (".dockerignore", b"*.secret\n", 0o644),
        ("src/f.txt", b"from the context\n", 0o644),
        ("one.txt", b"one\n", 0o755),
        ("key.secret", b"never\n", 0o600),
    ])
}

struct Built {
    id: doze_oci::Digest,
    lines: Vec<Value>,
}

fn build(engine: &Arc<Engine<SimFs>>, request: &Request, body: &[u8]) -> Result<Built, (String, Vec<Value>)> {
    let mut out = Vec::new();
    let built = super::build(engine, request, None, body, &mut out, &|| false).map_err(|e| (e.to_string(), Vec::new()))?;
    let lines: Vec<Value> = out
        .split(|b| *b == b'\n')
        .filter(|l| !l.is_empty())
        .map(|l| serde_json::from_slice(l).unwrap())
        .collect();
    match built {
        Ok(id) => Ok(Built { id, lines }),
        Err(f) => Err((f.message, lines)),
    }
}

fn text(lines: &[Value]) -> String {
    lines
        .iter()
        .filter_map(|l| l.get("stream").and_then(Value::as_str))
        .collect()
}

fn config_of(engine: &Engine<SimFs>, id: &doze_oci::Digest) -> Value {
    serde_json::from_slice(&engine.blob(id).unwrap()).unwrap()
}

fn history(config: &Value) -> Vec<String> {
    config["history"]
        .as_array()
        .unwrap()
        .iter()
        .map(|h| h["created_by"].as_str().unwrap().to_owned())
        .collect()
}

fn request() -> Request {
    Request {
        tags: vec!["built:1".into()],
        rm: true,
        ..Request::default()
    }
}

#[test]
fn a_multi_stage_build_makes_mobys_config_and_history() {
    let (_, engine) = up();
    let built = build(&engine, &request(), &files()).unwrap();
    let out = text(&built.lines);
    assert!(out.starts_with("Step 1/17 : ARG BASE=registry.test/app:1\n"), "{out}");
    assert!(out.contains("Step 2/17 : FROM $BASE AS base\n"));
    assert!(out.contains(" ---> Running in "));
    assert!(out.contains(" ---> Removed intermediate container "));
    assert!(out.contains("Step 14/17 : FROM scratch\n ---> \n"), "{out}");
    assert!(out.ends_with(&format!("Successfully built {}\nSuccessfully tagged built:1\n", &built.id.hex()[..12])));
    let auxes = built.lines.iter().filter(|l| l.get("aux").is_some()).count();
    assert_eq!(auxes, 2, "one id per stage");

    let image = engine.image("built:1").unwrap();
    assert_eq!(image.config, built.id);
    let last = config_of(&engine, &built.id);
    assert_eq!(last["config"]["Entrypoint"], serde_json::json!(["/f"]));
    assert_eq!(last["config"]["Env"][0], "PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin");
    assert_eq!(last["rootfs"]["diff_ids"].as_array().unwrap().len(), 2);
    let h = history(&last);
    assert!(h[0].starts_with("/bin/sh -c #(nop) COPY file:") && h[0].ends_with(" in /f.txt "), "{h:?}");
    assert!(h[1].starts_with("/bin/sh -c #(nop) COPY --chown=5:6 --chmod=600 file:"), "{h:?}");
    assert_eq!(h[2], "/bin/sh -c #(nop)  ENTRYPOINT [\"/f\"]");

    // The scratch stage's files: the one from the first stage, and the one --chown and --chmod made.
    let tree = super::tree::of_image(&engine, &image).unwrap();
    let wanted = std::collections::BTreeSet::from([b"f.txt".to_vec()]);
    let contents = super::tree::contents(&engine, &image, &tree, &wanted).unwrap();
    assert_eq!(contents[b"f.txt".as_slice()].as_slice(), b"from the context\n");
    let one = tree.get(b"one").unwrap();
    assert_eq!((one.uid, one.gid, one.mode), (5, 6, 0o600));
}

#[test]
fn the_first_stage_has_each_instruction_as_moby_records_it() {
    let (_, engine) = up();
    let mut request = request();
    request.target = Some("base".into());
    request.build_args.insert("V".into(), Some("7".into()));
    request.build_args.insert("UNUSED".into(), Some("x".into()));
    request.labels.insert("com.example".into(), "a b".into());
    let built = build(&engine, &request, &files()).unwrap();
    let out = text(&built.lines);
    assert!(out.contains("Step 14/14 : LABEL com.example=a b\n"), "{out}");
    assert!(out.contains("[Warning] One or more build-args [UNUSED] were not consumed\n"));
    let config = config_of(&engine, &built.id);
    check_config(&config["config"]);
    check_history(&config);
    check_files(&engine, &built.id);
}

fn check_config(c: &Value) {
    assert_eq!(c["WorkingDir"], "/app");
    assert_eq!(c["User"], "1000");
    assert_eq!(c["Cmd"], serde_json::json!(["run"]));
    assert_eq!(c["Labels"], serde_json::json!({ "l": "x", "restart": "no", "com.example": "a b" }));
    assert_eq!(c["ExposedPorts"], serde_json::json!({ "80/tcp": {}, "53/udp": {} }));
    assert_eq!(c["Volumes"], serde_json::json!({ "/data": {} }));
    assert_eq!(c["Healthcheck"], serde_json::json!({ "Test": ["CMD-SHELL", "probe"], "Interval": 5_000_000_000_i64 }));
    let env: Vec<String> = serde_json::from_value(c["Env"].clone()).unwrap();
    assert_eq!(env, vec!["PATH=/bin", "A=7", "B=two words"]);
}

fn check_history(config: &Value) {
    let h = history(config);
    let ours: Vec<&str> = h.iter().map(String::as_str).collect();
    assert_eq!(ours[0], "/bin/sh -c #(nop)  ARG V=1");
    assert_eq!(ours[1], "/bin/sh -c #(nop)  ENV A=7 B=two words");
    assert_eq!(ours[2], "/bin/sh -c #(nop) WORKDIR /app");
    assert!(ours[3].starts_with("/bin/sh -c #(nop) COPY dir:") && ours[3].ends_with(" in ./src/ "));
    assert_eq!(ours[4], "|1 V=7 /bin/sh -c make");
    assert_eq!(ours[5], "/bin/sh -c #(nop)  LABEL l=x");
    assert_eq!(ours[6], "/bin/sh -c #(nop)  EXPOSE 80 53/udp");
    assert_eq!(ours[7], "/bin/sh -c #(nop)  VOLUME [/data]");
    assert_eq!(ours[8], "/bin/sh -c #(nop)  USER 1000");
    assert_eq!(
        ours[9],
        "/bin/sh -c #(nop)  HEALTHCHECK &{Test:[CMD-SHELL probe] Interval:5s Timeout:0s StartPeriod:0s StartInterval:0s Retries:0}"
    );
    assert_eq!(ours[10], "/bin/sh -c #(nop)  CMD [\"run\"]");
    assert_eq!(ours[11], "/bin/sh -c #(nop)  LABEL com.example=a b");
    let empty: Vec<bool> = config["history"].as_array().unwrap().iter().map(|e| e.get("empty_layer").is_some()).collect();
    assert_eq!(empty, vec![true, true, false, false, false, true, true, true, true, true, true, true]);
}

/// The files: WORKDIR's directory, the context's (not the ignored one), RUN's.
fn check_files(engine: &Arc<Engine<SimFs>>, id: &doze_oci::Digest) {
    let image = engine.image(&id.to_string()).unwrap();
    let tree = super::tree::of_image(engine, &image).unwrap();
    assert!(tree.is_dir(b"app"));
    let f = tree.get(b"app/src/f.txt").unwrap();
    assert_eq!((f.uid, f.gid, f.mode, f.mtime), (0, 0, 0o644, 1_700_000_000));
    assert!(tree.get(b"made-by-run").is_some());
    assert!(tree.under(b"").all(|(p, _)| !p.ends_with(b".secret")));
    // The intermediate images are kept, named so that clients see none of them.
    assert!(engine.images().iter().filter(|i| super::only_intermediate(i)).count() >= 10);
    assert!(!super::only_intermediate(&engine.image("built:1").unwrap()));
}

#[test]
fn a_second_build_is_all_cache_and_a_changed_file_misses_from_there() {
    let (world, engine) = up();
    let first = build(&engine, &request(), &files()).unwrap();
    let calls = world.state.lock().unwrap().calls.len();
    let started = std::time::Instant::now();
    let again = build(&engine, &request(), &files()).unwrap();
    let took = started.elapsed();
    assert_eq!(again.id, first.id);
    let out = text(&again.lines);
    assert_eq!(out.matches(" ---> Using cache\n").count(), 14, "{out}");
    assert!(!out.contains("Running in"));
    assert_eq!(world.state.lock().unwrap().calls.len(), calls, "no container for a cached build");
    assert!(took < std::time::Duration::from_secs(2), "{took:?}");

    let changed = context(&[
        ("Dockerfile", DOCKERFILE.as_bytes(), 0o644),
        ("src/f.txt", b"changed\n", 0o644),
        ("one.txt", b"one\n", 0o755),
    ]);
    let third = build(&engine, &request(), &changed).unwrap();
    assert_ne!(third.id, first.id);
    let out = text(&third.lines);
    // ARG, ENV, WORKDIR from the cache; COPY src/ and everything after it again (the scratch stage's too: its
    // first COPY takes the changed file).
    assert_eq!(out.matches(" ---> Using cache\n").count(), 3, "{out}");

    let mut nocache = request();
    nocache.no_cache = true;
    let fourth = build(&engine, &nocache, &files()).unwrap();
    assert!(!text(&fourth.lines).contains("Using cache"));
}

#[test]
fn quiet_prints_the_id_only() {
    let (_, engine) = up();
    let mut request = request();
    request.quiet = true;
    let built = build(&engine, &request, &files()).unwrap();
    assert_eq!(text(&built.lines), format!("{}\n", built.id));
    assert!(built.lines.iter().all(|l| l.get("aux").is_none()));
}

#[test]
fn failures_are_mobys() {
    let (_, engine) = up();
    let parse = |dockerfile: &str| {
        let body = context(&[("Dockerfile", dockerfile.as_bytes(), 0o644)]);
        build(&engine, &request(), &body)
    };
    let (message, _) = parse("FROM registry.test/app:1\nFOO bar\n").err().unwrap();
    assert!(message.contains("dockerfile parse error on line 2: unknown instruction: FOO"), "{message}");
    let (message, lines) = parse("FROM registry.test/app:1\nCOPY nothere /x\n").err().unwrap();
    assert_eq!(
        message,
        "COPY failed: file not found in build context or excluded by .dockerignore: stat nothere: file does not exist"
    );
    assert!(lines.last().unwrap().get("errorDetail").is_some());
    let mut request = request();
    request.target = Some("nope".into());
    let (message, _) = build(&engine, &request, &files()).err().unwrap();
    assert!(message.contains("failed to reach build target nope in Dockerfile"));
    let (message, _) = parse("FROM scratch\nRUN true\n").err().unwrap();
    assert!(message.contains("FROM scratch"), "{message}");
    let (message, _) = parse("FROM registry.test/app:1\nADD https://example.invalid/x /x\n").err().unwrap();
    assert!(message.contains("does not fetch URLs"));
    let body = context(&[("other", b"x", 0o644)]);
    let (message, _) = build(&engine, &self::request(), &body).err().unwrap();
    assert!(message.contains("Cannot locate specified Dockerfile: Dockerfile"));
}

#[test]
fn onbuild_triggers_run_in_the_next_build() {
    let (_, engine) = up();
    let parent = context(&[("Dockerfile", b"FROM registry.test/app:1\nONBUILD ENV TRIGGERED=yes\n", 0o644)]);
    let mut request = request();
    request.tags = vec!["parent:1".into()];
    let built = build(&engine, &request, &parent).unwrap();
    assert_eq!(config_of(&engine, &built.id)["config"]["OnBuild"], serde_json::json!(["ENV TRIGGERED=yes"]));
    let child = context(&[("Dockerfile", b"FROM parent:1\nCMD [\"x\"]\n", 0o644)]);
    request.tags = vec!["child:1".into()];
    let built = build(&engine, &request, &child).unwrap();
    assert!(text(&built.lines).contains("# Executing 1 build trigger\n"));
    let config = config_of(&engine, &built.id);
    assert!(config["config"]["Env"].as_array().unwrap().iter().any(|e| e == "TRIGGERED=yes"));
    assert!(config["config"].get("OnBuild").is_none_or(Value::is_null));
}

/// Three steps on the base: ENV, RUN (a layer), LABEL.
fn small(label: &str) -> Vec<u8> {
    let dockerfile = format!("FROM registry.test/app:1\nENV A=1\nRUN make\nLABEL l={label}\n");
    context(&[("Dockerfile", dockerfile.as_bytes(), 0o644)])
}

fn tagged(tag: &str) -> Request {
    Request {
        tags: vec![tag.into()],
        rm: true,
        ..Request::default()
    }
}

/// The ids of a built image's chain of build parents, the image first (Moby's `Parent`, followed down).
fn chain(engine: &Engine<SimFs>, top: &doze_oci::Digest) -> Vec<doze_oci::Digest> {
    let mut out = vec![top.clone()];
    let images = engine.images();
    while let Some(parent) = images
        .iter()
        .find(|i| i.config == *out.last().unwrap())
        .and_then(|i| i.parent.clone())
    {
        out.push(parent);
    }
    out
}

fn ids(engine: &Engine<SimFs>) -> Vec<doze_oci::Digest> {
    engine.images().iter().map(|i| i.config.clone()).collect()
}

/// `docker rmi` of a built image deletes it and the build's images under it (Moby, checked against 29.5.2:
/// `Untagged:` for its name, `Deleted:` for it and each parent), down to the base, which has a name; the cache
/// entries go with them, so the same build runs every step again.
#[test]
fn rmi_of_a_built_image_deletes_it_and_its_build_parents() {
    let (_, engine) = up();
    let base = engine.image("registry.test/app:1").unwrap().config;
    let built = build(&engine, &tagged("built:1"), &small("1")).unwrap();
    let chain = chain(&engine, &built.id);
    assert_eq!(chain.len(), 4, "LABEL, RUN, ENV, then the base: {chain:?}");
    assert_eq!(chain[3], base);
    let inspect = crate::docker::inspect::image(&engine, &engine.image("built:1").unwrap());
    assert_eq!(inspect["Parent"], chain[1].to_string(), "Moby's Parent");
    let done = engine.remove_image("built:1", false).unwrap();
    let expected: Vec<(bool, String)> = std::iter::once((false, "docker.io/library/built:1".to_owned()))
        .chain(chain[..3].iter().map(|d| (true, d.to_string())))
        .collect();
    assert_eq!(done, expected);
    assert_eq!(ids(&engine), vec![base], "only the base is left");
    let again = build(&engine, &tagged("built:1"), &small("1")).unwrap();
    assert!(!text(&again.lines).contains("Using cache"), "{}", text(&again.lines));
}

/// Parents another image was built on, or a container uses, stay (and so do theirs); `noprune` keeps them all.
#[test]
fn rmi_keeps_parents_another_image_or_a_container_needs() {
    let (_, engine) = up();
    let one = build(&engine, &tagged("built:1"), &small("1")).unwrap();
    let two = build(&engine, &tagged("built:2"), &small("2")).unwrap();
    let (c1, c2) = (chain(&engine, &one.id), chain(&engine, &two.id));
    assert_eq!(c1[1..], c2[1..], "the same RUN and ENV images under both");
    let done = engine.remove_image("built:1", false).unwrap();
    assert_eq!(done, vec![(false, "docker.io/library/built:1".to_owned()), (true, c1[0].to_string())]);
    // A container on the ENV image: the RUN image goes, the ENV image (and the base) stay.
    let spec = crate::engine::CreateSpec {
        image: c2[2].to_string(),
        ..crate::engine::CreateSpec::default()
    };
    let container = engine.create(spec).unwrap().id;
    let done = engine.remove_image("built:2", false).unwrap();
    assert_eq!(
        done,
        vec![
            (false, "docker.io/library/built:2".to_owned()),
            (true, c2[0].to_string()),
            (true, c2[1].to_string()),
        ]
    );
    assert!(ids(&engine).contains(&c2[2]));
    engine.remove(&container, true, false).unwrap();
    // `--no-prune`: the image only.
    let three = build(&engine, &tagged("built:3"), &small("3")).unwrap();
    let done = engine.remove_image_pruning("built:3", false, false).unwrap();
    assert_eq!(done, vec![(false, "docker.io/library/built:3".to_owned()), (true, three.id.to_string())]);
    // A second name: untagged only, the build's own name for it is not one a client sees.
    let four = build(&engine, &tagged("built:4"), &small("4")).unwrap();
    engine.tag("built:4", "other:1").unwrap();
    assert_eq!(engine.remove_image("built:4", false).unwrap(), vec![(false, "docker.io/library/built:4".to_owned())]);
    assert_eq!(engine.image("other:1").unwrap().config, four.id);
}

/// `docker builder prune`: the dangling entries (no named image on them) first; `--all` the rest too, and the cache
/// with them; never the base or a named image, and the bytes freed are reported.
#[test]
fn builder_prune_takes_the_cache_and_reports_what_it_freed() {
    let (_, engine) = up();
    let base = engine.image("registry.test/app:1").unwrap().config;
    let kept = build(&engine, &tagged("kept:1"), &small("1")).unwrap();
    let left = build(&engine, &tagged("left:1"), &small("2")).unwrap();
    engine.remove_image_pruning("left:1", false, false).unwrap();
    let (c1, _) = (chain(&engine, &kept.id), left);
    let prune = |all| crate::engine::BuildCachePrune {
        all,
        ..crate::engine::BuildCachePrune::default()
    };
    // Nothing dangles: the RUN and ENV images are under kept:1. (left:1 had no image of its own under it.)
    let (deleted, _) = engine.prune_build_cache(&prune(false)).unwrap();
    assert!(deleted.is_empty(), "{deleted:?}");
    // kept:1 untagged by --no-prune: its LABEL, RUN and ENV images dangle now.
    engine.tag("kept:1", "again:1").unwrap();
    engine.remove_image_pruning("kept:1", false, false).unwrap();
    engine.remove_image_pruning("again:1", false, false).unwrap();
    let (deleted, freed) = engine.prune_build_cache(&prune(false)).unwrap();
    assert_eq!(deleted.len(), 2, "the RUN and ENV images: {deleted:?}");
    assert!(deleted.contains(&c1[1].hex().to_owned()) && deleted.contains(&c1[2].hex().to_owned()));
    assert!(freed > 0, "the RUN step's layer");
    assert_eq!(ids(&engine), vec![base]);
    // --all: a named build keeps its image; its steps and the cache go, and the next build runs each again. A
    // narrowed --all that takes nothing (all newer than `until`) leaves them as they were.
    let named = build(&engine, &tagged("named:1"), &small("1")).unwrap();
    let narrowed = crate::engine::BuildCachePrune {
        all: true,
        older_than_ms: Some(1),
        ..crate::engine::BuildCachePrune::default()
    };
    assert_eq!(engine.prune_build_cache(&narrowed).unwrap(), (Vec::new(), 0));
    let (deleted, _) = engine.prune_build_cache(&prune(true)).unwrap();
    assert_eq!(deleted.len(), 2, "{deleted:?}");
    assert_eq!(engine.image("named:1").unwrap().config, named.id);
    let again = build(&engine, &tagged("named:1"), &small("1")).unwrap();
    assert!(!text(&again.lines).contains("Using cache"));
    assert_eq!(engine.prune_build_cache(&prune(false)).unwrap(), (Vec::new(), 0));
}
