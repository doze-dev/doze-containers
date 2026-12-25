#![allow(clippy::unwrap_used)]

use super::*;

fn share(path: &str, tag: &str, name: Option<&str>) -> ShareSpec {
    ShareSpec {
        host_path: path.to_owned(),
        tag: tag.to_owned(),
        name: name.map(str::to_owned),
        read_only: false,
    }
}

fn located(shares: &Shares, path: &str) -> Option<(String, String)> {
    shares
        .locate(path)
        .map(|(spec, relative)| (share_root(spec), relative))
}

#[test]
fn a_path_is_found_in_the_share_that_holds_it() {
    let mut shares = Shares::default();
    assert!(
        shares
            .add(&share("/Users/me/app", "binds", Some("s1")))
            .unwrap()
    );
    assert!(
        shares
            .add(&share("/Users/me/app/vendor", "binds", Some("s2")))
            .unwrap()
    );
    assert!(shares.add(&share("/opt/data", "data", None)).unwrap());
    let at = |path: &str| located(&shares, path);
    assert_eq!(
        at("/Users/me/app"),
        Some(("binds/s1".into(), String::new()))
    );
    assert_eq!(
        at("/Users/me/app/src/a.js"),
        Some(("binds/s1".into(), "src/a.js".into()))
    );
    // The deeper share wins.
    assert_eq!(
        at("/Users/me/app/vendor/x"),
        Some(("binds/s2".into(), "x".into()))
    );
    assert_eq!(at("/opt/data/"), Some(("data".into(), String::new())));
    // A name that merely begins like a share's is not in it.
    assert_eq!(at("/Users/me/app2"), None);
    assert_eq!(at("/Users/me/application/x"), None);
    assert_eq!(at("/Users/me"), None);
    assert_eq!(at("/"), None);
    // The guest's own paths are host paths like any other: in no share.
    assert_eq!(at("/proc"), None);
    assert_eq!(at("/data/volumes"), None);
    // Not absolute, or climbing: never found.
    assert_eq!(at("Users/me/app"), None);
    assert_eq!(at("/Users/me/app/../../other"), None);
}

#[test]
fn the_root_can_be_a_share() {
    let mut shares = Shares::default();
    shares.add(&share("/", "all", None)).unwrap();
    assert_eq!(
        located(&shares, "/etc/hosts"),
        Some(("all".into(), "etc/hosts".into()))
    );
    assert_eq!(located(&shares, "/"), Some(("all".into(), String::new())));
}

#[test]
fn what_cannot_be_added() {
    let mut shares = Shares::default();
    let code = |result: Result<bool, Fault>| result.unwrap_err().code;
    for tag in ["", "a/b", "..", ".hidden", "a b", &"t".repeat(36)] {
        assert_eq!(
            code(shares.add(&share("/a", tag, None))),
            ErrorCode::Invalid,
            "{tag}"
        );
    }
    assert_eq!(
        code(shares.add(&share("/a", "t", Some("../x")))),
        ErrorCode::Invalid
    );
    assert_eq!(
        code(shares.add(&share("relative", "t", None))),
        ErrorCode::Invalid
    );
    assert_eq!(
        code(shares.add(&share("/a/../b", "t", None))),
        ErrorCode::Invalid
    );
    assert!(shares.add(&share("/a", "t", Some("one"))).unwrap());
    // The same again is nothing new; with another flag it is the same share, changed.
    assert!(!shares.add(&share("/a", "t", Some("one"))).unwrap());
    let read_only = ShareSpec {
        read_only: true,
        ..share("/a", "t", Some("one"))
    };
    assert!(shares.add(&read_only).unwrap());
    assert!(shares.get("/a").unwrap().read_only);
    // One host path, one place; one place, one host path; a device shows one directory or several.
    assert_eq!(
        code(shares.add(&share("/a", "u", Some("one")))),
        ErrorCode::Conflict
    );
    assert_eq!(
        code(shares.add(&share("/b", "t", Some("one")))),
        ErrorCode::Conflict
    );
    assert_eq!(
        code(shares.add(&share("/b", "t", None))),
        ErrorCode::Conflict
    );
    assert!(shares.remove("/a").is_some());
    assert!(shares.remove("/a").is_none());
    assert!(shares.is_empty());
}

#[test]
fn a_folder_made_again_on_the_host_takes_its_new_name() {
    let mut shares = Shares::default();
    shares.add(&share("/a", "t", Some("one"))).unwrap();
    assert!(shares.add(&share("/a", "t", Some("two"))).unwrap());
    assert_eq!(located(&shares, "/a/x"), Some(("t/two".into(), "x".into())));
    // The name it had is free, and is one share, not two.
    assert_eq!(shares.iter().count(), 1);
    assert!(shares.add(&share("/b", "t", Some("one"))).unwrap());
}

#[test]
fn the_refusal_names_the_path_and_what_is_shared() {
    let mut shares = Shares::default();
    let fault = shares.outside("/etc/passwd");
    assert!(fault.message.contains("/etc/passwd") && fault.message.contains("nothing is shared"));
    assert_eq!(fault.exit_code, Some(125));
    shares.add(&share("/Users/me", "home", None)).unwrap();
    assert!(shares.outside("/etc").message.contains("shared: /Users/me"));
}
