//! The calls that are streams or wait: logs, attach, wait, exec, stats, top, resize.

use std::io::Write;
use std::time::Duration;

use doze_containers_proto::ErrorCode;
use doze_containers_proto::control::Exec;
use doze_dockerapi::body::{ExecCreateRequest, ExecStartRequest};
use doze_dockerapi::parse::{Timestamp, parse_timestamp};
use doze_dockerapi::route::{LogsParams, WaitCondition};
use doze_dockerapi::{ApiError, Route};
use std::sync::Arc;

use doze_fs::fs::Fs;
use serde_json::json;

use super::http::peer_gone;
use super::{Exchange, api_error, not_yet};
use crate::engine::life::WaitFor;
use crate::streams::{AttachOptions, LogOptions, attach, bridge, send_logs};
use crate::util::{now_nanos, rfc3339_nanos};

const RAW: &str = "application/vnd.docker.raw-stream";
const MULTIPLEXED: &str = "application/vnd.docker.multiplexed-stream";

fn nanos(text: Option<&str>) -> Result<u64, ApiError> {
    let now = Timestamp::from_nanos(i64::try_from(now_nanos()).unwrap_or(i64::MAX));
    let at = text
        .filter(|t| !t.is_empty() && *t != "0")
        .map(|t| parse_timestamp(t, now))
        .transpose()?;
    Ok(at.map_or(0, |t| u64::try_from(t.as_nanos()).unwrap_or(0)))
}

fn logs<F: Fs>(x: &mut Exchange<'_, F>, id: &str, params: &LogsParams) -> Result<(), ApiError> {
    let record = x.engine.inspect(id).map_err(api_error)?;
    if !params.stdout && !params.stderr {
        return Err(ApiError::BadRequest(
            "Bad parameters: you must choose at least one stream".to_owned(),
        ));
    }
    let options = LogOptions {
        follow: params.follow,
        tail: params.tail_lines(),
        timestamps: params.timestamps,
        since: nanos(params.since.as_deref())?,
        until: nanos(params.until.as_deref())?,
        stdout: params.stdout,
        stderr: params.stderr,
        framed: !record.request.tty,
    };
    let engine = x.engine;
    x.stream(
        if record.request.tty { RAW } else { MULTIPLEXED },
        |out, probe| {
            // A follower that waits on a sleeping container is told when its client leaves.
            let waiting = options
                .follow
                .then(|| engine.log(&record.id).ok())
                .flatten();
            let _watch = waiting.and_then(|log| super::gone::when_gone(probe, move || log.nudge()));
            send_logs(engine, &record.id, &options, out, &|| peer_gone(probe))
        },
    );
    Ok(())
}

fn wait<F: Fs>(
    x: &mut Exchange<'_, F>,
    id: &str,
    condition: WaitCondition,
) -> Result<(), ApiError> {
    let id = x.engine.resolve(id).map_err(api_error)?;
    let what = match condition {
        WaitCondition::NotRunning => WaitFor::NotRunning,
        WaitCondition::NextExit => WaitFor::NextExit,
        WaitCondition::Removed => WaitFor::Removed,
    };
    let engine = x.engine;
    // The headers go at once, as Docker's do: a client that waits for them before it starts the container is
    // not kept waiting for the container to exit.
    x.stream("application/json", |out, probe| {
        let body = match engine.wait(&id, what, &|| peer_gone(probe)) {
            Ok(code) => json!({ "StatusCode": code }),
            Err(fault) if fault.code == doze_containers_proto::ErrorCode::Cancelled => {
                return Err(std::io::ErrorKind::BrokenPipe.into());
            }
            Err(fault) => json!({ "StatusCode": 125, "Error": { "Message": fault.message } }),
        };
        out.write_all(format!("{body}\n").as_bytes())
    });
    Ok(())
}

/// The detach sequence a client named, or Docker's default.
fn detach_keys(named: Option<&str>) -> Result<Vec<u8>, ApiError> {
    doze_dockerapi::parse::parse_detach_keys(
        named.filter(|k| !k.is_empty()).unwrap_or("ctrl-p,ctrl-q"),
    )
}

fn exec_create<F: Fs>(x: &mut Exchange<'_, F>, id: &str) -> Result<(), ApiError> {
    let body: ExecCreateRequest = x.parse()?;
    let spec = Exec {
        container: id.to_owned(),
        argv: body.cmd.0,
        env: body.env,
        user: Some(body.user).filter(|u| !u.is_empty()),
        working_dir: Some(body.working_dir).filter(|w| !w.is_empty()),
        tty: body.tty,
    };
    let keys = if body.tty {
        detach_keys(Some(body.detach_keys.as_str()))?
    } else {
        Vec::new()
    };
    let exec = x.engine.exec_create(spec).map_err(api_error)?;
    x.engine.set_exec_attach(&exec, keys, body.attach_stdin);
    x.json(201, &json!({ "Id": exec }))
}

fn exec_start<F: Fs>(x: &mut Exchange<'_, F>, exec: &str) -> Result<(), ApiError> {
    let body: ExecStartRequest = x.parse()?;
    let view = x.engine.exec_inspect(exec).map_err(api_error)?;
    let stream = match x.engine.exec_start(exec) {
        Ok(stream) => stream,
        // Started before, or a program that could not be run (its exit code is the exec's now, 126 or 127).
        Err(f) if !body.detach && (f.code == ErrorCode::Conflict || f.exit_code.is_some()) => {
            refuse_on_stream(x, view.spec.tty, &f.message);
            return Ok(());
        }
        Err(f) => return Err(api_error(f)),
    };
    if let Some([rows, cols]) = body.console_size {
        let _ = x.engine.resize(
            exec,
            true,
            u16::try_from(cols).unwrap_or(80),
            u16::try_from(rows).unwrap_or(24),
        );
    }
    if body.detach {
        // Nobody reads it: its output is read and dropped so that the process is not held back by a full pipe.
        let _ = std::thread::Builder::new()
            .name("exec-drain".into())
            .stack_size(128 * 1024)
            .spawn(move || {
                let mut stream = stream;
                stream.close_write();
                let _ = std::io::copy(&mut stream, &mut std::io::sink());
            });
        x.empty(200);
        return Ok(());
    }
    if let Some((to_client, from_client, close)) =
        x.hijack(if view.spec.tty { RAW } else { MULTIPLEXED })
    {
        let keys = x.engine.exec_detach_keys(exec);
        // An exec made without `AttachStdin` reads nothing (Moby gives it /dev/null): its input is closed at
        // once, not when the client half-closes, which a client that attached no input may never do. (2,000 execs
        // 8 at a time: 6 hung until their CLI was killed, the agent's stream held open for an input that never
        // ended.)
        let from_client: Box<dyn std::io::Read + Send> = if x.engine.exec_takes_input(exec) {
            // A terminal's client that goes hangs up on its shell, which would otherwise hold the container awake.
            let (engine, id) = (Arc::clone(x.engine), exec.to_owned());
            Box::new(crate::engine::HangsUp::new(
                from_client,
                Box::new(move || engine.exec_hang_up(&id)),
            ))
        } else {
            Box::new(std::io::empty())
        };
        // The client asks for the exit code as soon as the output ends: it is waited for (at most 2 s) before the
        // end is sent. (8 at a time, 43 of 300 `sh -c 'exit 3'` were told 0.)
        let (engine, id) = (Arc::clone(x.engine), exec.to_owned());
        let before_close = Box::new(move || {
            let _ = engine.wait_for(std::time::Duration::from_secs(2), |inner| {
                inner.execs.get(&id).is_none_or(|e| e.exit_code.is_some())
            });
        });
        bridge(stream, to_client, from_client, keys, close, before_close);
    }
    Ok(())
}

/// A start that fails, not detached: Moby takes the connection over first, answers 101 or 200 and writes the
/// refusal as the exec's output (a stdout frame when there is no terminal), never an error status. Two cases
/// reach here. An exec started already: Compose's `watch` attaches to every exec it makes and then starts it
/// again (`tarDockerClient.Exec`), and an error status was a failed sync to it ("Error handling changed files")
/// though the files had arrived. A program that cannot be run (`/bin/sh` in an image without one): the client
/// reads the exit code (126, 127) from the exec's inspect, as Testcontainers' port wait does in its Ryuk, which
/// has no shell; a 404 to the attach failed its every container.
fn refuse_on_stream<F: Fs>(x: &mut Exchange<'_, F>, tty: bool, message: &str) {
    let Some((mut to_client, _from_client, close)) = x.hijack(if tty { RAW } else { MULTIPLEXED })
    else {
        return;
    };
    let line = format!("{message}\r\n");
    let mut out = Vec::with_capacity(line.len() + 8);
    if !tty {
        out.extend_from_slice(&[1, 0, 0, 0]);
        out.extend_from_slice(&u32::try_from(line.len()).unwrap_or(u32::MAX).to_be_bytes());
    }
    out.extend_from_slice(line.as_bytes());
    let _ = to_client.write_all(&out).and_then(|()| to_client.flush());
    close();
}

fn exec_inspect<F: Fs>(x: &mut Exchange<'_, F>, exec: &str) -> Result<(), ApiError> {
    let view = x.engine.exec_inspect(exec).map_err(api_error)?;
    x.json(200, &json!({
        "ID": view.id, "Running": view.running, "ExitCode": view.exit_code, "Pid": view.pid, "ContainerID": view.container,
        "ProcessConfig": { "tty": view.spec.tty, "entrypoint": view.spec.argv.first(), "arguments": view.spec.argv.get(1..),
            "privileged": false, "user": view.spec.user.clone().unwrap_or_default() },
        "OpenStdin": true, "OpenStderr": true, "OpenStdout": true, "CanRemove": false, "DetachKeys": "",
    }))
}

fn attach_to<F: Fs>(
    x: &mut Exchange<'_, F>,
    id: &str,
    params: &doze_dockerapi::route::AttachParams,
) -> Result<(), ApiError> {
    let record = x.engine.inspect(id).map_err(api_error)?;
    let types = params.stream && params.stdin && record.request.open_stdin;
    // One asleep is woken; one that is only frozen is thawed for somebody who can type into it.
    if record.asleep || types {
        x.engine
            .rouse(&record.id, crate::engine::Trigger::Attach)
            .map_err(api_error)?;
    }
    let hub = x.engine.hub_of(&record.id);
    let engine = x.engine;
    let Some((mut to_client, from_client, close)) =
        x.hijack(if record.request.tty { RAW } else { MULTIPLEXED })
    else {
        return Ok(());
    };
    if params.logs {
        let options = LogOptions {
            framed: !record.request.tty,
            stdout: params.stdout,
            stderr: params.stderr,
            ..LogOptions::default()
        };
        let _ = send_logs(engine, &record.id, &options, &mut to_client, &|| false);
    }
    if params.stream {
        // Detach keys work with a terminal, as under Docker; the client's own, or `ctrl-p,ctrl-q`.
        let keys = if record.request.tty {
            detach_keys(params.detach_keys.as_deref())?
        } else {
            Vec::new()
        };
        let options = AttachOptions {
            stdin: types,
            output: params.stdout || params.stderr,
            detach_keys: keys,
        };
        let input = if types {
            Box::new(engine.typed_into(&record.id, from_client))
        } else {
            from_client
        };
        attach(&hub, options, to_client, input, close);
    }
    Ok(())
}

/// `blkio_stats`: the bytes read from and written to the disk, as one device (the agent sums them): `docker stats` adds
/// every entry up for its BLOCK I/O column. Empty where the guest does not count them.
fn blkio(bytes: Option<(Option<u64>, Option<u64>)>) -> serde_json::Value {
    let Some((Some(read), Some(written))) = bytes else {
        return json!({});
    };
    let one = |op, value: u64| json!({ "major": 0, "minor": 0, "op": op, "value": value });
    json!({ "io_service_bytes_recursive": [one("read", read), one("write", written)] })
}

fn stats<F: Fs>(x: &mut Exchange<'_, F>, id: &str, stream: bool) -> Result<(), ApiError> {
    let record = x.engine.inspect(id).map_err(api_error)?;
    let engine = x.engine;
    let sample = move || {
        let stats = engine.stats(&record.id);
        let now = rfc3339_nanos(now_nanos());
        // The network's bytes as one interface (the agent sums them): `docker stats` adds every interface up.
        let networks = match stats.as_ref().map(|s| (s.rx_bytes, s.tx_bytes)) {
            Some((Some(rx), Some(tx))) => json!({ "eth0": { "rx_bytes": rx, "tx_bytes": tx } }),
            _ => json!({}),
        };
        let disk = blkio(stats.as_ref().map(|s| (s.read_bytes, s.written_bytes)));
        let (memory, cpu, pids) = stats.map_or((0, 0, 0), |s| {
            (s.memory_bytes, s.cpu_usec.saturating_mul(1000), s.pids)
        });
        let limit = match record.request.resources.memory {
            0 => u64::from(engine.vm_size().memory_mb) << 20,
            bytes => u64::try_from(bytes).unwrap_or(0),
        };
        let cpu_stats = json!({ "cpu_usage": { "total_usage": cpu, "usage_in_kernelmode": 0, "usage_in_usermode": 0 },
            "system_cpu_usage": u64::try_from(now_nanos()).unwrap_or(0).saturating_mul(u64::from(engine.vm_size().cpus)), "online_cpus": engine.vm_size().cpus,
            "throttling_data": { "periods": 0, "throttled_periods": 0, "throttled_time": 0 } });
        json!({ "read": now, "preread": "0001-01-01T00:00:00Z", "name": format!("/{}", record.name), "id": record.id,
            "pids_stats": { "current": pids }, "num_procs": 0, "storage_stats": {}, "blkio_stats": disk, "networks": networks,
            "cpu_stats": cpu_stats, "precpu_stats": { "cpu_usage": { "total_usage": 0 }, "system_cpu_usage": 0, "online_cpus": 0 },
            "memory_stats": { "usage": memory, "limit": limit, "stats": {} } })
    };
    if !stream {
        return x.json(200, &sample());
    }
    x.stream("application/json", |out, probe| {
        loop {
            out.write_all(format!("{}\n", sample()).as_bytes())?;
            out.flush()?;
            std::thread::sleep(Duration::from_secs(1));
            if peer_gone(probe) {
                return Err(std::io::ErrorKind::BrokenPipe.into());
            }
        }
    });
    Ok(())
}

/// `top`: the engine has no process list from the agent, so this runs the image's own `ps` in the container.
fn top<F: Fs>(x: &mut Exchange<'_, F>, id: &str, ps_args: Option<&str>) -> Result<(), ApiError> {
    let record = x.engine.inspect(id).map_err(api_error)?;
    let mut argv = vec!["ps".to_owned()];
    argv.extend(
        ps_args
            .unwrap_or("-ef")
            .split_whitespace()
            .map(str::to_owned),
    );
    let (code, output) = x
        .engine
        .capture(&record.id, argv, Duration::from_secs(10))
        .map_err(|fault| match fault.exit_code {
            Some(_) => not_yet(
                "`top` for an image that has no `ps`",
                "a process list from the agent",
            ),
            None => api_error(fault),
        })?;
    if code != Some(0) {
        return Err(ApiError::Internal(format!(
            "ps in the container failed: {}",
            String::from_utf8_lossy(&output).trim()
        )));
    }
    let text = String::from_utf8_lossy(&output);
    let mut lines = text.lines();
    let titles: Vec<&str> = lines
        .next()
        .unwrap_or_default()
        .split_whitespace()
        .collect();
    let processes: Vec<Vec<String>> = lines
        .map(|line| {
            let mut fields: Vec<String> = line.split_whitespace().map(str::to_owned).collect();
            if fields.len() > titles.len() && !titles.is_empty() {
                let tail = fields.split_off(titles.len() - 1).join(" ");
                fields.push(tail);
            }
            fields
        })
        .collect();
    x.json(200, &json!({ "Titles": titles, "Processes": processes }))
}

pub(super) fn answer<F: Fs>(x: &mut Exchange<'_, F>, route: Route) -> Result<(), ApiError> {
    match route {
        Route::ContainerLogs { id, params } => logs(x, &id, &params),
        Route::ContainerAttach { id, params } => attach_to(x, &id, &params),
        Route::ContainerWait { id, condition } => wait(x, &id, condition),
        Route::ExecCreate { id } => exec_create(x, &id),
        Route::ExecStart { id } => exec_start(x, &id),
        Route::ExecInspect { id } => exec_inspect(x, &id),
        Route::ExecResize { id, params } => {
            let (cols, rows) = (
                u16::try_from(params.width).unwrap_or(80),
                u16::try_from(params.height).unwrap_or(24),
            );
            x.engine.resize(&id, true, cols, rows).map_err(api_error)?;
            x.empty(200);
            Ok(())
        }
        Route::ContainerResize { id, params } => {
            let (cols, rows) = (
                u16::try_from(params.width).unwrap_or(80),
                u16::try_from(params.height).unwrap_or(24),
            );
            x.engine.resize(&id, false, cols, rows).map_err(api_error)?;
            x.empty(200);
            Ok(())
        }
        Route::ContainerStats { id, params } => stats(x, &id, params.stream && !params.one_shot),
        Route::ContainerTop { id, ps_args } => top(x, &id, ps_args.as_deref()),
        _ => Err(not_yet("this call", "nothing in the engine is behind it")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_disks_bytes_are_told_where_they_are_counted() {
        let told = blkio(Some((Some(7), Some(9))));
        let of = |i: usize| {
            let one = &told["io_service_bytes_recursive"][i];
            (one["op"].as_str(), one["value"].as_u64())
        };
        assert_eq!(
            (of(0), of(1)),
            ((Some("read"), Some(7)), (Some("write"), Some(9)))
        );
        for not in [None, Some((None, None)), Some((None, Some(1)))] {
            assert_eq!(blkio(not), json!({}), "never a 0 for what is not known");
        }
    }
}
