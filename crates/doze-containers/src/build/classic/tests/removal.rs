//! What a build leaves, taken away: `docker rmi` of built images and their build parents, and `docker builder
//! prune`.

use super::*;

/// Three steps on the base: ENV, RUN (a layer), LABEL.
fn small(label: &str) -> Vec<u8> {
    let dockerfile = format!("FROM registry.test/app:1\nENV A=1\nRUN make\nLABEL l={label}\n");
    context(&[("Dockerfile", dockerfile.as_bytes(), 0o644)])
}

fn tagged(tag: &str) -> Request {
    Request {
        tags: vec![tag.into()],
        rm: true,
        platform: super::fixture_platform(),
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
    let expected: Vec<(bool, String)> =
        std::iter::once((false, "docker.io/library/built:1".to_owned()))
            .chain(chain[..3].iter().map(|d| (true, d.to_string())))
            .collect();
    assert_eq!(done, expected);
    assert_eq!(ids(&engine), vec![base], "only the base is left");
    let again = build(&engine, &tagged("built:1"), &small("1")).unwrap();
    assert!(
        !text(&again.lines).contains("Using cache"),
        "{}",
        text(&again.lines)
    );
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
    assert_eq!(
        done,
        vec![
            (false, "docker.io/library/built:1".to_owned()),
            (true, c1[0].to_string())
        ]
    );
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
    let done = engine
        .remove_image_pruning("built:3", false, false)
        .unwrap();
    assert_eq!(
        done,
        vec![
            (false, "docker.io/library/built:3".to_owned()),
            (true, three.id.to_string())
        ]
    );
    // A second name: untagged only, the build's own name for it is not one a client sees.
    let four = build(&engine, &tagged("built:4"), &small("4")).unwrap();
    engine.tag("built:4", "other:1").unwrap();
    assert_eq!(
        engine.remove_image("built:4", false).unwrap(),
        vec![(false, "docker.io/library/built:4".to_owned())]
    );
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
    engine
        .remove_image_pruning("again:1", false, false)
        .unwrap();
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
    assert_eq!(
        engine.prune_build_cache(&narrowed).unwrap(),
        (Vec::new(), 0)
    );
    let (deleted, _) = engine.prune_build_cache(&prune(true)).unwrap();
    assert_eq!(deleted.len(), 2, "{deleted:?}");
    assert_eq!(engine.image("named:1").unwrap().config, named.id);
    let again = build(&engine, &tagged("named:1"), &small("1")).unwrap();
    assert!(!text(&again.lines).contains("Using cache"));
    assert_eq!(
        engine.prune_build_cache(&prune(false)).unwrap(),
        (Vec::new(), 0)
    );
}
