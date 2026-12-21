//! Each control request in the engine's log.

use doze_containers_proto::control::Op;

/// Each request goes to the engine's log, who asked and what (`control: top asked engine.wake`), so that what
/// a client did, and that looking woke nothing, can be read there.
#[allow(clippy::print_stderr)] // WHY: the daemon's log is its standard error
pub(super) fn log_op(client: &str, op: &Op) {
    eprintln!("control: {client} asked {}", said(op));
}

/// An op as the log says it: its name, and what it names (`container.stop web`, `image.pull redis:8`).
fn said(op: &Op) -> String {
    let Ok(serde_json::Value::Object(fields)) = serde_json::to_value(op) else {
        return "an op".to_owned();
    };
    let name = fields
        .get("op")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("an op");
    let subject = ["container", "reference", "image", "name", "secs"]
        .iter()
        .find_map(|key| match fields.get(*key)? {
            serde_json::Value::String(s) => Some(s.clone()),
            serde_json::Value::Number(n) => Some(n.to_string()),
            _ => None,
        });
    match subject {
        Some(subject) => format!("{name} {subject}"),
        None => name.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use doze_containers_proto::control::Op;

    use super::said;

    #[test]
    fn an_op_is_said_by_its_name_and_what_it_names() {
        assert_eq!(said(&Op::EngineWake), "engine.wake");
        let stop = Op::ContainerStop {
            container: "web".into(),
            grace_secs: Some(3),
        };
        assert_eq!(said(&stop), "container.stop web");
        let pull = Op::ImagePull {
            reference: "redis:8".into(),
            platform: None,
        };
        assert_eq!(said(&pull), "image.pull redis:8");
        assert_eq!(said(&Op::EngineWarm { secs: Some(300) }), "engine.warm 300");
        assert_eq!(said(&Op::EngineWarm { secs: None }), "engine.warm");
    }

    #[test]
    fn a_change_of_settings_is_said_by_its_name_alone() {
        use doze_containers_proto::control::{Configure, Proxy, ProxyMode};
        let change = Configure {
            memory_mb: Some(8192),
            proxy: Some(Proxy {
                mode: ProxyMode::Manual,
                http: Some("http://ana:hunter2@proxy.test:3128".into()),
                ..Proxy::default()
            }),
            ..Configure::default()
        };
        // What it sets may hold a proxy's password: none of it goes to the log.
        assert_eq!(
            said(&Op::EngineConfigure(Box::new(change))),
            "engine.configure"
        );
        assert_eq!(said(&Op::EngineSettings), "engine.settings");
    }
}
