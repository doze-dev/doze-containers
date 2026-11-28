//! What a container really got, as `tests/oracle/record.py` saw it on a Docker engine, next to what this crate
//! says it will get: the environment, and the entry point and command.

use doze_compose::{Error, Project, container_environment};
use serde_json::Value;

use super::Flat;
use super::ours::Around;

/// The command of the image the recorder runs (`alpine`), which a service without a command falls back to.
const IMAGE_CMD: &str = r#"["/bin/sh"]"#;

fn entries(v: &Value) -> impl Iterator<Item = (&String, &Value)> {
    v.as_object().into_iter().flatten()
}

/// The recorded containers into the neutral form.
pub(crate) fn theirs(engine: &Value, f: &mut Flat) {
    for (service, env) in entries(&engine["env"]) {
        f.put(format!("engine.env.{service}"), "ran");
        for (name, value) in entries(env) {
            f.put(
                format!("engine.env.{service}.{name}"),
                value.as_str().unwrap_or_default(),
            );
        }
    }
    for (service, got) in entries(&engine["cmd"]) {
        f.put(
            format!("engine.cmd.{service}.entrypoint"),
            &got["entrypoint"],
        );
        f.put(format!("engine.cmd.{service}.cmd"), &got["cmd"]);
        // PID 1's own view, recorded only for a service with a command and no entry point of its own.
        if got["cmdline"]
            .as_array()
            .is_some_and(|words| !words.is_empty())
            && got["cmd"] != serde_json::json!(["/bin/sh"])
        {
            f.put(format!("engine.cmd.{service}.cmdline"), &got["cmdline"]);
        }
    }
}

/// What this crate says those same containers get.
pub(crate) fn ours(
    p: &Project,
    around: &Around<'_>,
    engine: &Value,
    f: &mut Flat,
) -> Result<(), Error> {
    for (name, _) in entries(&engine["env"]) {
        let Some(service) = p.services.get(name) else {
            continue;
        };
        f.put(format!("engine.env.{name}"), "ran");
        let env = container_environment(service, around.env, around.files)?;
        // The engine adds TERM to a container that has a terminal.
        if service.tty == Some(true) && !env.contains_key("TERM") {
            f.put(format!("engine.env.{name}.TERM"), "xterm");
        }
        for (key, value) in env {
            f.put(format!("engine.env.{name}.{key}"), value);
        }
    }
    for (name, _) in entries(&engine["cmd"]) {
        let Some(service) = p.services.get(name) else {
            continue;
        };
        let json = |words: &Vec<String>| serde_json::to_string(words).unwrap();
        let entrypoint = service.entrypoint.as_ref();
        let command = service.command.as_ref().filter(|words| !words.is_empty());
        f.put(
            format!("engine.cmd.{name}.entrypoint"),
            entrypoint.map_or("null".to_owned(), json),
        );
        // No command of its own: nothing when the service sets an entry point, else the image's command.
        let cmd = match (command, entrypoint.is_some_and(|e| !e.is_empty())) {
            (Some(words), _) => json(words),
            (None, true) => "[]".to_owned(),
            (None, false) => IMAGE_CMD.to_owned(),
        };
        f.put(format!("engine.cmd.{name}.cmd"), cmd);
        if let (Some(words), None) = (command, entrypoint) {
            f.put(format!("engine.cmd.{name}.cmdline"), json(words));
        }
    }
    Ok(())
}
