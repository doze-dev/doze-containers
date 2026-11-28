use super::*;

/// The one document of `text`.
fn one(text: &str) -> Node {
    let mut docs = parse(text, 0).unwrap();
    assert_eq!(docs.len(), 1);
    docs.remove(0)
}

fn kind_of(text: &str) -> Kind {
    let root = one(&format!("k: {text}"));
    match &root.get("k").unwrap().val {
        Val::Scalar(s) => s.kind,
        _ => panic!("not a scalar"),
    }
}

#[test]
fn plain_scalars_resolve_and_quoted_ones_stay_strings() {
    assert_eq!(kind_of("true"), Kind::Bool);
    assert_eq!(kind_of("12"), Kind::Int);
    assert_eq!(kind_of("0x1f"), Kind::Int);
    assert_eq!(kind_of("1_000"), Kind::Int);
    assert_eq!(kind_of("12345678901234567890"), Kind::Int);
    assert_eq!(kind_of("123456789012345678901234567890"), Kind::Float);
    let texts = [
        ("0x10", "16"),
        ("0755", "493"),
        ("1e3", "1000"),
        ("1e6", "1e+06"),
        ("TRUE", "true"),
    ];
    for (written, read) in texts {
        let root = one(&format!("k: {written}"));
        assert_eq!(root.get("k").unwrap().text(), Some(read));
    }
    assert_eq!(kind_of("1.5"), Kind::Float);
    assert_eq!(kind_of("~"), Kind::Null);
    assert_eq!(kind_of("yes"), Kind::Str);
    assert_eq!(kind_of("8080:80"), Kind::Str);
    assert_eq!(kind_of("\"12\""), Kind::Str);
    assert_eq!(kind_of("'true'"), Kind::Str);
    assert_eq!(kind_of("1.2.3"), Kind::Str);
    assert_eq!(kind_of("2024-01-01"), Kind::Time);
    assert_eq!(kind_of("\"2024-01-01\""), Kind::Str);
    assert_eq!(kind_of("!!str 12"), Kind::Str);
}

#[test]
fn a_number_reads_as_go_prints_it() {
    let root = one("v: 1.10");
    assert_eq!(root.get("v").unwrap().text(), Some("1.1"));
}

#[test]
fn anchors_aliases_and_merge_keys() {
    let text = "
base: &base
  image: alpine
  restart: always
web:
  <<: *base
  image: nginx
list:
  <<: [*base, {restart: never, user: root}]
";
    let root = one(text);
    let web = root.get("web").unwrap();
    assert_eq!(web.get("image").unwrap().text(), Some("nginx"));
    assert_eq!(web.get("restart").unwrap().text(), Some("always"));
    assert!(web.get("<<").is_none());
    let list = root.get("list").unwrap();
    assert_eq!(list.get("restart").unwrap().text(), Some("always"));
    assert_eq!(list.get("user").unwrap().text(), Some("root"));
}

#[test]
fn a_quoted_merge_key_is_an_ordinary_key() {
    let root = one("a: {\"<<\": 1}");
    assert!(root.get("a").unwrap().get("<<").is_some());
}

#[test]
fn tags_and_lines_are_kept() {
    let root = one("a: 1\nb: !reset null\nc: !override\n  - x\n");
    assert_eq!(root.get("b").unwrap().tag, Tag::Reset);
    assert_eq!(root.get("c").unwrap().tag, Tag::Override);
    assert_eq!(root.get("b").unwrap().line, 2);
}

#[test]
fn what_is_refused() {
    assert!(
        parse("a: 1\na: 2\n", 0)
            .unwrap_err()
            .message
            .contains("twice")
    );
    assert!(parse("a: *nope\n", 0).is_err());
    assert!(parse("[a: b]: 1\n", 0).is_err());
    for key in ["1", "1.5", "true", "~", "2024-01-01"] {
        let e = parse(&format!("{key}: v\n"), 0).unwrap_err();
        assert!(
            e.message.contains("is not a string"),
            "{key}: {}",
            e.message
        );
    }
    assert!(parse("\"1\": v\n", 0).is_ok());
    assert!(parse("a: [1, 2\n", 0).is_err());
    let deep = "[".repeat(200) + &"]".repeat(200);
    assert!(parse(&deep, 0).unwrap_err().message.contains("levels deep"));
}

#[test]
fn an_alias_bomb_is_stopped_by_the_node_limit() {
    let mut text = String::from("a0: &a0 [x, x, x, x, x, x, x, x, x, x]\n");
    for i in 1..12 {
        let p = i - 1;
        text.push_str(&format!(
            "a{i}: &a{i} [*a{p}, *a{p}, *a{p}, *a{p}, *a{p}, *a{p}, *a{p}, *a{p}, *a{p}, *a{p}]\n"
        ));
    }
    assert!(parse(&text, 0).unwrap_err().message.contains("aliases"));
}

#[test]
fn documents() {
    assert!(parse("", 0).unwrap().is_empty());
    assert!(parse("# only a comment\n", 0).unwrap().is_empty());
    let docs = parse("a: &x 1\n---\nb: 2\n", 0).unwrap();
    assert_eq!(docs.len(), 2);
    assert!(docs[1].get("b").is_some());
    // An anchor does not reach into the next document.
    assert!(parse("a: &x 1\n---\nb: *x\n", 0).is_err());
}
