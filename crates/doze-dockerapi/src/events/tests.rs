use super::*;

const T0: Timestamp = Timestamp {
    secs: 1_700_000_000,
    nanos: 250,
};

fn container(action: &str) -> EventMessage {
    EventMessage::new(TYPE_CONTAINER, action, "abc123def456", T0)
        .with("image", "ghcr.io/org/app:1.2")
        .with("name", "web")
        .with("com.docker.compose.project", "shop")
}

fn filter(json: &str) -> EventFilter {
    EventFilter::new(Filters::parse(json).unwrap(), None, None).unwrap()
}

#[test]
fn wire_shape() {
    let e = container("start");
    assert_eq!(
        String::from_utf8(e.to_line()).unwrap(),
        "{\"Type\":\"container\",\"Action\":\"start\",\"Actor\":{\"ID\":\"abc123def456\",\"Attributes\":{\"com.docker.compose.project\":\"shop\",\"image\":\"ghcr.io/org/app:1.2\",\"name\":\"web\"}},\"scope\":\"local\",\"time\":1700000000,\"timeNano\":1700000000000000250}\n"
    );
    let back: EventMessage = serde_json::from_slice(&e.to_line()).unwrap();
    assert_eq!(back, e);
    assert_eq!(back.at(), T0);
    // Older daemons add status, id and from; they are ignored.
    let old: EventMessage =
        serde_json::from_str(r#"{"status":"start","id":"abc","from":"alpine","Type":"container","Action":"start","Actor":{"ID":"abc"},"time":5}"#).unwrap();
    assert_eq!(
        (old.actor.id.as_str(), old.at()),
        ("abc", Timestamp::from_secs(5))
    );
}

#[test]
fn action_spellings() {
    assert_eq!(
        health_status_action(HealthStatus::Healthy),
        "health_status: healthy"
    );
    assert_eq!(
        health_status_action(HealthStatus::Unhealthy),
        "health_status: unhealthy"
    );
    assert_eq!(exec_create_action("ls -l /"), "exec_create: ls -l /");
    assert_eq!(exec_start_action("ls -l /"), "exec_start: ls -l /");
    assert_eq!(EXEC_DIE_ACTION, "exec_die");
}

#[test]
fn no_filters_sees_everything() {
    assert!(EventFilter::default().matches(&container("start")));
    assert!(filter("{}").matches(&EventMessage::new(TYPE_IMAGE, "pull", "alpine:latest", T0)));
}

#[test]
fn by_type_and_event() {
    let start = container("start");
    assert!(filter(r#"{"type":["container"]}"#).matches(&start));
    assert!(!filter(r#"{"type":["image"]}"#).matches(&start));
    assert!(filter(r#"{"type":["image","container"]}"#).matches(&start));
    assert!(filter(r#"{"event":["start","die"]}"#).matches(&start));
    assert!(!filter(r#"{"event":["die"]}"#).matches(&start));
    // An exact filter does not match by prefix.
    assert!(!filter(r#"{"event":["sta"]}"#).matches(&start));
    assert!(filter(r#"{"scope":["local"]}"#).matches(&start));
    assert!(!filter(r#"{"scope":["swarm"]}"#).matches(&start));
}

#[test]
fn health_and_exec_actions_match_without_their_tail() {
    let healthy = container(health_status_action(HealthStatus::Healthy));
    let unhealthy = container(health_status_action(HealthStatus::Unhealthy));
    assert!(filter(r#"{"event":["health_status"]}"#).matches(&healthy));
    assert!(filter(r#"{"event":["health_status"]}"#).matches(&unhealthy));
    assert!(filter(r#"{"event":["health_status: healthy"]}"#).matches(&healthy));
    assert!(!filter(r#"{"event":["health_status: healthy"]}"#).matches(&unhealthy));
    let exec = container(&exec_create_action("sh -c true"));
    assert!(filter(r#"{"event":["exec_create"]}"#).matches(&exec));
    assert!(!filter(r#"{"event":["exec_start"]}"#).matches(&exec));
    let die = container(EXEC_DIE_ACTION)
        .with("execID", "e1")
        .with("exitCode", "0");
    assert!(filter(r#"{"event":["exec_die"]}"#).matches(&die));
    assert!(!filter(r#"{"event":["exec_create"]}"#).matches(&die));
    assert!(!filter(r#"{"event":["die"]}"#).matches(&die));
}

#[test]
fn by_container_id_prefix_or_name() {
    let e = container("die");
    assert!(filter(r#"{"container":["abc123def456"]}"#).matches(&e));
    assert!(filter(r#"{"container":["abc"]}"#).matches(&e));
    assert!(filter(r#"{"container":["web"]}"#).matches(&e));
    assert!(filter(r#"{"container":["nope","we"]}"#).matches(&e));
    assert!(!filter(r#"{"container":["db"]}"#).matches(&e));
    let image = EventMessage::new(TYPE_IMAGE, "pull", "alpine:latest", T0).with("name", "alpine");
    assert!(!filter(r#"{"container":["web"]}"#).matches(&image));
    let volume = EventMessage::new(TYPE_VOLUME, "create", "data", T0);
    assert!(filter(r#"{"volume":["data"]}"#).matches(&volume));
    assert!(!filter(r#"{"volume":["other"]}"#).matches(&volume));
}

#[test]
fn by_image() {
    let e = container("create");
    assert!(filter(r#"{"image":["ghcr.io/org/app:1.2"]}"#).matches(&e));
    assert!(filter(r#"{"image":["ghcr.io/org/app"]}"#).matches(&e));
    assert!(!filter(r#"{"image":["ghcr.io/org"]}"#).matches(&e));
    assert!(!filter(r#"{"image":["ghcr.io/org/app:1.3"]}"#).matches(&e));
    let pull = EventMessage::new(TYPE_IMAGE, "pull", "localhost:5000/app:2", T0)
        .with("name", "localhost:5000/app");
    assert!(filter(r#"{"image":["localhost:5000/app"]}"#).matches(&pull));
    assert!(filter(r#"{"image":["localhost:5000/app:2"]}"#).matches(&pull));
    assert_eq!(strip_tag("localhost:5000/app"), "localhost:5000/app");
    assert_eq!(strip_tag("app@sha256:abc"), "app@sha256:abc");
    assert_eq!(strip_tag("app:1"), "app");
}

#[test]
fn by_label() {
    let e = container("start");
    assert!(filter(r#"{"label":["com.docker.compose.project=shop"]}"#).matches(&e));
    assert!(filter(r#"{"label":["com.docker.compose.project"]}"#).matches(&e));
    assert!(!filter(r#"{"label":["com.docker.compose.project=other"]}"#).matches(&e));
    // Every label asked for must hold.
    assert!(!filter(r#"{"label":["com.docker.compose.project=shop","missing"]}"#).matches(&e));
    // Keys combine with "and"; the legacy map form works the same.
    assert!(
        filter(r#"{"type":{"container":true},"label":{"com.docker.compose.project=shop":true}}"#)
            .matches(&e)
    );
    assert!(
        !filter(r#"{"type":["image"],"label":["com.docker.compose.project=shop"]}"#).matches(&e)
    );
}

#[test]
fn time_window() {
    let e = container("start");
    let window = |since: Option<i64>, until: Option<i64>| {
        EventFilter::new(
            Filters::default(),
            since.map(Timestamp::from_secs),
            until.map(Timestamp::from_secs),
        )
        .unwrap()
    };
    assert!(window(Some(1_700_000_000), None).matches(&e));
    assert!(!window(Some(1_700_000_001), None).matches(&e));
    assert!(window(None, Some(1_700_000_001)).matches(&e));
    assert!(!window(None, Some(1_700_000_000)).matches(&e));
    assert!(window(Some(1_699_999_999), Some(1_700_000_001)).in_window(&e));
    let exact = EventFilter::new(Filters::default(), Some(T0), Some(T0)).unwrap();
    assert!(exact.matches(&e));
    assert!(!exact.ended(T0));
    assert!(exact.ended(Timestamp {
        secs: T0.secs,
        nanos: T0.nanos + 1
    }));
    assert!(!window(None, None).ended(Timestamp::from_secs(i64::MAX)));
}

#[test]
fn unknown_filter_key_is_refused() {
    let e =
        EventFilter::new(Filters::parse(r#"{"colour":["red"]}"#).unwrap(), None, None).unwrap_err();
    assert_eq!(
        (e.status(), e.to_string().as_str()),
        (400, "invalid filter 'colour'")
    );
}
