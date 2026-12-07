//! `docker cp` (the archive routes), `export`, `diff` and `top`, over the agent's file requests.

use doze_containers_proto::guest::{ChangeKind, PathStat};
use doze_dockerapi::route::ArchiveParams;
use doze_dockerapi::{ApiError, Route};
use doze_fs::fs::Fs;
use serde_json::json;

use super::{Exchange, api_error, not_yet};
use crate::util::{base64, rfc3339_nanos};

/// The stat header Docker's `cp` reads: base64 of JSON, with the mode as Go's `os.FileMode` (the type in high bits).
fn stat_header(stat: &PathStat) -> String {
    let kind = stat.mode & 0o170_000;
    let go_type: u32 = match kind {
        0o040_000 => 1 << 31,
        0o120_000 => 1 << 27,
        0o010_000 => 1 << 25,
        0o140_000 => 1 << 24,
        0o060_000 => 1 << 26,
        0o020_000 => (1 << 26) | (1 << 21),
        _ => 0,
    };
    let special = [(0o4000, 1u32 << 23), (0o2000, 1 << 22), (0o1000, 1 << 20)]
        .iter()
        .filter(|(bit, _)| stat.mode & bit != 0)
        .fold(0, |acc, (_, go)| acc | go);
    let nanos =
        u128::try_from(stat.mtime_secs).unwrap_or(0) * 1_000_000_000 + u128::from(stat.mtime_nanos);
    let body = json!({ "name": stat.name, "size": stat.size, "mode": (stat.mode & 0o777) | go_type | special, "mtime": rfc3339_nanos(nanos), "linkTarget": stat.link_target });
    base64(body.to_string().as_bytes())
}

fn archive<F: Fs>(
    x: &mut Exchange<'_, F>,
    id: &str,
    params: &ArchiveParams,
    head: bool,
) -> Result<(), ApiError> {
    if head {
        let stat = x.engine.path_stat(id, &params.path).map_err(api_error)?;
        x.headers(
            200,
            vec![
                ("X-Docker-Container-Path-Stat", stat_header(&stat)),
                ("Content-Type", "application/x-tar".to_owned()),
            ],
            b"",
        );
        return Ok(());
    }
    let (stat, mut stream) = x.engine.archive_get(id, &params.path).map_err(api_error)?;
    let header = stat_header(&stat);
    x.extra = vec![("X-Docker-Container-Path-Stat", header)];
    x.stream("application/x-tar", |out, _| {
        crate::util::copy_bulk(&mut stream, out, 1 << 20).map(|_| ())
    });
    Ok(())
}

/// The archive of a `PUT`, plain: Docker takes it as a tar, or a tar compressed with gzip, zstd, bzip2 or xz
/// (Testcontainers' `CopyToContainer` sends gzip). The first two are read here as they come; the other two are
/// refused in words.
fn plain<'a>(body: &'a mut dyn std::io::Read) -> Result<Box<dyn std::io::Read + 'a>, ApiError> {
    let mut body = std::io::BufReader::with_capacity(64 * 1024, body);
    let head =
        std::io::BufRead::fill_buf(&mut body).map_err(|e| ApiError::BadRequest(e.to_string()))?;
    Ok(match head {
        [0x1f, 0x8b, ..] => Box::new(flate2::read::MultiGzDecoder::new(body)),
        [0x28, 0xb5, 0x2f, 0xfd, ..] => Box::new(
            ruzstd::decoding::StreamingDecoder::new(body)
                .map_err(|e| ApiError::BadRequest(format!("the archive is not zstd: {e}")))?,
        ),
        [b'B', b'Z', b'h', ..] | [0xfd, b'7', b'z', b'X', b'Z', 0, ..] => {
            return Err(ApiError::BadRequest(
                "Doze Containers takes an archive as a tar, plain or compressed with gzip or zstd; not bzip2 or xz".into(),
            ));
        }
        _ => Box::new(body),
    })
}

fn put<F: Fs>(x: &mut Exchange<'_, F>, id: &str, params: &ArchiveParams) -> Result<(), ApiError> {
    // The owner Docker gives with `copyUIDGID` is the container's user; root when it has none.
    let chown = params.copy_uid_gid.then(|| {
        x.engine
            .inspect(id)
            .ok()
            .and_then(|c| c.request.user)
            .unwrap_or_else(|| "0:0".to_owned())
    });
    // The archive is read from the client as it comes and written to the agent as it is read.
    let Some(mut conn) = x.conn.take() else {
        return Ok(());
    };
    let (put, whole) = {
        let mut body = conn
            .body(&x.head)
            .map_err(|e| ApiError::BadRequest(e.to_string()))?;
        let put = plain(&mut body).and_then(|mut archive| {
            x.engine
                .archive_put(
                    id,
                    &params.path,
                    params.no_overwrite_dir_non_dir,
                    chown,
                    &mut archive,
                )
                .map_err(api_error)
        });
        (put, body.drain(1 << 20))
    };
    if whole {
        x.conn = Some(conn);
    }
    put?;
    x.empty(200);
    Ok(())
}

fn top<F: Fs>(x: &mut Exchange<'_, F>, id: &str) -> Result<(), ApiError> {
    let all = x.engine.top(id).map_err(api_error)?;
    let now = crate::util::now_ms() / 1000;
    let processes: Vec<Vec<String>> = all
        .iter()
        .map(|p| {
            let user = if p.uid == 0 {
                "root".to_owned()
            } else {
                p.uid.to_string()
            };
            let started = rfc3339_nanos(u128::from(p.start_unix_secs) * 1_000_000_000);
            let stime = if now.saturating_sub(p.start_unix_secs) < 86_400 {
                started.get(11..16).unwrap_or_default().to_owned()
            } else {
                started.get(5..10).unwrap_or_default().to_owned()
            };
            let secs = p.cpu_usec / 1_000_000;
            let time = format!("{:02}:{:02}:{:02}", secs / 3600, secs / 60 % 60, secs % 60);
            vec![
                user,
                p.pid.to_string(),
                p.ppid.to_string(),
                "0".to_owned(),
                stime,
                p.tty.clone().unwrap_or_else(|| "?".to_owned()),
                time,
                p.command.join(" "),
            ]
        })
        .collect();
    x.json(200, &json!({ "Titles": ["UID", "PID", "PPID", "C", "STIME", "TTY", "TIME", "CMD"], "Processes": processes }))
}

pub(super) fn answer<F: Fs>(x: &mut Exchange<'_, F>, route: Route) -> Result<(), ApiError> {
    match route {
        Route::ContainerArchiveHead { id, params } => archive(x, &id, &params, true),
        Route::ContainerArchiveGet { id, params } => archive(x, &id, &params, false),
        Route::ContainerArchivePut { id, params } => put(x, &id, &params),
        Route::ContainerExport { id } => {
            let mut stream = x.engine.export(&id).map_err(api_error)?;
            x.stream("application/x-tar", |out, _| {
                crate::util::copy_bulk(&mut stream, out, 1 << 20).map(|_| ())
            });
            Ok(())
        }
        Route::ContainerChanges { id } => {
            let changes = x.engine.changes(&id).map_err(api_error)?;
            let kind = |k: ChangeKind| match k {
                ChangeKind::Modified => 0,
                ChangeKind::Added => 1,
                ChangeKind::Deleted => 2,
            };
            let listed: Vec<_> = changes
                .iter()
                .map(|c| json!({ "Path": c.path, "Kind": kind(c.kind) }))
                .collect();
            x.json(200, &listed)
        }
        Route::ContainerTop { id, ps_args }
            if ps_args
                .as_deref()
                .is_none_or(|a| a.is_empty() || a == "-ef") =>
        {
            top(x, &id)
        }
        _ => Err(not_yet("this call", "nothing in the engine is behind it")),
    }
}
