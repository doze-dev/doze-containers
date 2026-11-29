#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;

use proptest::prelude::*;

use super::*;

fn asked(path: &str) -> (String, String, String) {
    let asked = Asked::new(path).unwrap();
    (asked.path.clone(), asked.name(), asked.relative())
}

fn triple(path: &str, name: &str, relative: &str) -> (String, String, String) {
    (path.to_owned(), name.to_owned(), relative.to_owned())
}

/// The names are the ones Docker's stat answer gave for these paths (tests/cp-golden/recorded/stat-*.txt).
#[test]
fn a_path_is_cleaned_as_docker_cleans_it_and_keeps_what_its_end_says() {
    assert_eq!(asked("/fx/file"), triple("/fx/file", "file", "fx/file"));
    assert_eq!(asked("fx/file"), triple("/fx/file", "file", "fx/file"));
    assert_eq!(asked("/fx/dir/"), triple("/fx/dir/", "dir", "fx/dir/"));
    assert_eq!(asked("/fx/dir/."), triple("/fx/dir/.", ".", "fx/dir/."));
    assert_eq!(asked("/fx/dir/./"), triple("/fx/dir/./", ".", "fx/dir/./"));
    assert_eq!(asked("/"), triple("/", "/", "."));
    assert_eq!(asked("/."), triple("/.", ".", "."));
    assert_eq!(asked("."), triple("/.", ".", "."));
    assert_eq!(asked("//fx///dir//"), triple("/fx/dir/", "dir", "fx/dir/"));
    // `..` is taken out as text, before any link could be followed, and never climbs past the root.
    assert_eq!(
        asked("/fx/dir/../../../../fx/file"),
        triple("/fx/file", "file", "fx/file")
    );
    assert_eq!(asked("/etc/.."), triple("/", "/", "."));
    assert_eq!(
        asked("../../etc/passwd"),
        triple("/etc/passwd", "passwd", "etc/passwd")
    );
    assert_eq!(
        asked("/fx/link-dir/../file"),
        triple("/fx/file", "file", "fx/file")
    );
    assert_eq!(Asked::new("/fx/dir/.").unwrap().directory(), b"/fx/dir");
    assert_eq!(Asked::new("").unwrap_err().message, "path cannot be empty");
    assert!(Asked::new("/a\0b").is_err());
}

#[test]
fn go_s_base_dir_clean_and_join() {
    for (path, last) in [
        ("", "."),
        ("/", "/"),
        ("///", "/"),
        ("a", "a"),
        ("/a/b", "b"),
        ("/a/b/", "b"),
        ("/a/b/.", "."),
        ("a/./", "."),
    ] {
        assert_eq!(base(path.as_bytes()), last.as_bytes(), "{path:?}");
    }
    assert_eq!(dir(b"/a/b/c"), b"/a/b");
    assert_eq!(dir(b"/a"), b"/");
    assert_eq!(dir(b"/"), b"/");
    assert_eq!(clean(b"/a/./b//../c/"), b"/a/c");
    assert_eq!(clean(b"a/../../.."), b"/");
    assert_eq!(join(b"/fx/p1", b"/abs-name"), b"/fx/p1/abs-name");
    assert_eq!(join(b"/", b"x"), b"/x");
    assert_eq!(join(b"/fx/p1", b""), b"/fx/p1");
}

/// The refusals are the sentences Docker's engine answered (recorded/hostile-*.txt).
#[test]
fn an_entry_goes_under_the_directory_or_is_refused_in_docker_s_words() {
    let at = |name: &str| place(b"/fx/p16", name.as_bytes());
    assert_eq!(at("new").unwrap(), Place::At(b"/fx/p16/new".to_vec()));
    assert_eq!(at("./a/b/").unwrap(), Place::At(b"/fx/p16/a/b".to_vec()));
    assert_eq!(
        at("/abs-name").unwrap(),
        Place::At(b"/fx/p16/abs-name".to_vec())
    );
    assert_eq!(
        at("sub/../../p16/back").unwrap(),
        Place::At(b"/fx/p16/back".to_vec())
    );
    for top in [".", "./", "", "a/..", "/"] {
        assert_eq!(at(top).unwrap(), Place::Top, "{top:?}");
    }
    assert_eq!(
        at("../escaped").unwrap_err().message,
        r#""../escaped" is outside of "/fx/p16""#
    );
    assert!(
        at("../p160/x").is_err(),
        "a sibling whose name starts the same"
    );
    assert!(at("a/../../..").is_err());
    // Into the root, everything is inside.
    assert_eq!(
        place(b"/", b"../../etc/x").unwrap(),
        Place::At(b"/etc/x".to_vec())
    );
    assert_eq!(place(b"/", b"..").unwrap(), Place::Top);
}

/// The refusals are the sentences Docker's engine answered (recorded/hostile-*.txt).
#[test]
fn a_link_entry_is_checked_as_text_the_way_docker_checks_it() {
    let link = |target: &str| check_symlink(b"/fx/p19", b"/fx/p19/up", target.as_bytes());
    assert!(link("adir").is_ok());
    assert!(link("../p19/adir").is_ok());
    assert!(
        link("/fx-outside").is_ok(),
        "an absolute target is the container's affair"
    );
    assert_eq!(
        link("../../fx-outside").unwrap_err().message,
        r#"invalid symlink "/fx/p19/up" -> "../../fx-outside""#
    );
    assert!(check_symlink(b"/fx/p19", b"/fx/p19/a/b/up", b"../../x").is_ok());
    assert!(check_symlink(b"/fx/p19", b"/fx/p19/a/b/up", b"../../../x").is_err());

    let hard = |target: &str| hardlink_target(b"/fx/p20", target.as_bytes());
    assert_eq!(hard("t/one").unwrap(), b"/fx/p20/t/one");
    assert_eq!(
        hard("/fx-outside/secret").unwrap(),
        b"/fx/p20/fx-outside/secret"
    );
    assert_eq!(
        hard("../../fx-outside/secret").unwrap_err().message,
        r#"invalid hardlink "/fx-outside/secret" -> "../../fx-outside/secret""#
    );
}

/// A tree of links, by path.
fn links(pairs: &[(&str, &str)]) -> BTreeMap<Vec<u8>, Vec<u8>> {
    pairs
        .iter()
        .map(|(at, to)| (at.as_bytes().to_vec(), to.as_bytes().to_vec()))
        .collect()
}

/// The targets are the `linkTarget`s Docker's stat answer gave (recorded/stat-link-*.txt).
#[test]
fn links_are_followed_inside_the_root_as_far_as_the_path_exists() {
    let tree = links(&[
        ("/fx/link-file", "file"),
        ("/fx/link-dir", "dir"),
        ("/fx/link-abs", "/fx/dir/inner"),
        ("/fx/link-dangling", "/nowhere/at/all"),
        ("/fx/link-climb", "../../../../../etc/passwd"),
        ("/a", "b"),
        ("/b", "/fx/link-dir/sub"),
        ("/loop", "loop2"),
        ("/loop2", "/loop"),
    ]);
    let go = |path: &str| {
        follow(path.as_bytes(), &mut |at| tree.get(at).cloned())
            .map(|found| String::from_utf8(found).unwrap())
    };
    assert_eq!(go("/fx/link-file").unwrap(), "/fx/file");
    assert_eq!(go("/fx/link-dir").unwrap(), "/fx/dir");
    assert_eq!(go("/fx/link-abs").unwrap(), "/fx/dir/inner");
    assert_eq!(go("/fx/link-dangling").unwrap(), "/nowhere/at/all");
    assert_eq!(go("/fx/link-climb").unwrap(), "/etc/passwd");
    assert_eq!(go("/a/deep").unwrap(), "/fx/dir/sub/deep");
    assert_eq!(go("/fx/file").unwrap(), "/fx/file");
    assert_eq!(go("/").unwrap(), "/");
    assert_eq!(go("/fx/link-dir/../../..").unwrap(), "/");
    assert_eq!(go("/loop"), None);
}

proptest! {
    /// Whatever an entry is called, where it goes is under the directory, clean, or it is refused.
    #[test]
    fn a_place_is_always_under_the_directory(
        into in "(/[a-z.]{1,4}){0,3}",
        name in "(\\.\\./|\\./|/|[a-z]{1,3}/|[a-z]{1,3}){0,8}",
    ) {
        let into = clean(into.as_bytes());
        if let Ok(Place::At(full)) = place(&into, name.as_bytes()) {
            prop_assert_eq!(&clean(&full), &full);
            let under = if into == b"/" { b"/".to_vec() } else { [into.as_slice(), b"/"].concat() };
            prop_assert!(full.starts_with(&under));
            prop_assert!(!full.split(|b| *b == b'/').any(|part| part == b".."));
        }
    }

    /// Following links never gives a path with `..` in it, whatever the links say.
    #[test]
    fn a_followed_path_is_clean(
        path in "(/(\\.\\.|[ab])){1,5}",
        targets in prop::collection::vec("(/|\\.\\./)?([ab]|\\.\\.)(/([ab]|\\.\\.)){0,2}", 2),
    ) {
        let tree = links(&[("/a", targets[0].as_str()), ("/a/b", targets[1].as_str())]);
        if let Some(found) = follow(path.as_bytes(), &mut |at| tree.get(at).cloned()) {
            prop_assert_eq!(&clean(&found), &found);
            prop_assert!(found.starts_with(b"/"));
        }
    }
}
