# doze-dockerapi: what is and is not verified

The crate's own tests check it against itself, against `docs/port/containers/spikes/s2-api-matrix.md`, against
field names and messages typed from Docker's API, and against Docker's own specification (below). It has also been
run, inside the engine, by real clients: the stock docker CLI (29.1.3 to 29.7.1), Compose (2.40.3, 5.4.0), buildx
and Testcontainers for Go, on this project's Mac and on a Linux host, several of them side by side with Moby 29.1.3
(`docs/port/containers/STATUS.md`: BuildKit builds, bind mounts, `docker cp` and Compose `watch`, Testcontainers
with Ryuk, registry logins). Those runs check what the scripts in `spikes/e0-containers/` exercise, not every
route or field. The planned replay of the whole S2 battery against the engine (spike S3 in
`docs/port/containers/SPIKES.md`) has not been run.

## Checked against Docker's specification (API 1.54, 2026-12-14)

`spec/swagger.yaml` is Moby's `api/swagger.yaml` at `api/v1.54.2` (`spec/PROVENANCE.md`). `tests/spec.rs` holds
that each of its 107 operations has a row of its own in the router, and so an answer: 63 built, 30 answered as Docker
answers on a machine in no swarm with no plugins, 14 refused by name (`docs/port/containers/COMPATIBILITY.md`).
The swarm answers' status and words (503, `errNoManager`, `errNoSwarm`, the cluster-volume update) and
`/build/cancel`'s were read from Moby's source at `docker-v29.5.2`.

Query parameters of built operations that the specification lists and the router does not read (none is fixed here):
- `GET /images/json`: `identity`.
- `GET /system/df`: `verbose` (and its body is the pre-1.52 shape, below).
- `POST /build` (the classic builder): `extrahosts`, `cachefrom`, `memory`, `memswap`, `cpushares`,
  `cpusetcpus`, `cpuperiod`, `cpuquota`, `shmsize`, `squash`, `outputs`.
- Read although 1.54's specification no longer lists it: `details` on `GET /containers/{id}/logs`.

Request and response bodies were not compared field by field with the specification.

## Checked against moby source (tag v28.0.0, read once, 2026-11-28)

The S2 capture was of engine 29.5.2 (API 1.54); the source read was v28.0.0 (API 1.48). Anything that changed
between them is not covered.

- Version errors: `client version X is too new. Maximum supported API version is Y` and
  `client version X is too old. Minimum supported API version is Y, please upgrade your client to a newer version`,
  classed as invalid-parameter. That this maps to HTTP 400 was not read.
- Booleans in a query: trimmed, lowercased; empty, `0`, `no`, `false`, `none` are false; anything else is true.
- Unknown path and wrong method: both 404 `{"message":"page not found"}`. `RouteError` keeps them apart;
  `From<RouteError> for ApiError` joins them as Docker does.
- Multiplexed stream: 8-byte header, type at byte 0, big-endian u32 size at bytes 4 to 7, types 0 to 3,
  unknown type refused.
- JSON progress lines end with `\r\n`; the `JSONMessage`, `JSONProgress` and `JSONError` tags and `omitempty`.
  `from`, `time`, `timeNano`, `start`, `hidecounts`, `units` are not modelled (ignored on input, never written).
- Events filter: the order and kind of each match (`event` exact, but prefix when the filter has
  `health_status`, `exec_create` or `exec_start`; `type` exact; `container`/`volume`/`network`/... prefix on
  actor id or `name` attribute **without looking at the event type**; `image` exact with and without tag; `label`).
- Ambiguous id prefix: 400-class, `multiple IDs found with provided prefix: x`. Not found: `No such container: x`.
- `since`/`until` in unix form: the part after the dot is a decimal fraction (`1.5` is 1.5 s).
- Restart policy messages, the `Invalid container name (...)` message, the mount validation messages and the
  `invalid mount config for type "x": ...` wrapper, `invalid X-Registry-Auth header: ...`, URL-safe base64 with
  padding, `invalid signal: x`.

## Not verified

Written from memory of Docker's behaviour, or decided here.

Versions
- `Supported::DEFAULT.min` is 1.44. v28.0.0 has 1.24; what 29.x has was not read. It is a field, set it.
- The body types follow API 1.54 as remembered. Fields added or removed between 1.44 and 1.54 are not
  versioned: one shape is written whatever version the client asked for.

Routing
- Path parameters may contain slashes for every resource (containers, networks, volumes, exec), as Docker's
  `{name:.*}` allows. So `DELETE /containers/a/start` is a remove of `a/start`, and a wrong method on an action
  path can report `MethodNotAllowed` with `DELETE` among the allowed methods.
- Broken percent-escapes and non-UTF-8 after decoding are a 400. Go accepts any bytes.
- Trailing slashes (`/networks/`) and absolute-form targets (`http://host/path`) are not routed.
- Six routes beyond the capture are present because the CLI uses them (`GET /_ping`, `/auth`, container and
  exec `resize`, `containers|networks|volumes/prune`, `/images/{name}/get`). Their parameters were written from memory; their names are now checked against the
  specification's (above).
  Every operation of the specification is routed (above); outside it, `/grpc`, `/build/cancel` and `GET`/`POST
  /containers/{id}/checkpoints` are. `DELETE /containers/{id}/checkpoints/{checkpoint}` is not (a pattern has one
  parameter here): it reads as a container's removal.
- Parameters the capture did not show (`limit`, `size`, `link`, `details`, `until`, `one-shot`, `ps_args`,
  `detachKeys`, `copyUIDGID`, `platform`, `noprune`, `shared-size`, `digests`, `buildargs`, `pull`, ...) are
  from memory. `pull` on `/build` is read as a boolean.
- `streams` in the endpoint table is this crate's reading (progress, logs, events, stats, tar downloads,
  hijacks). The matrix's own "Streams out" column is declared unreliable in S2. `wait` is marked not streaming
  although Docker sends its headers before the container exits. `events` is in the asleep set for its history
  only; a live stream needs deciding in the server.
- A missing `path` on archive routes is a 400 at routing time; Docker's text for it was not checked.
- `filters`: the error text (`invalid filter: ...`, `invalid filter 'x'`) and taking every key of the legacy
  map form whatever its boolean value.

Bodies
- `null` versus `[]`/`{}` on output: Go writes `null` for nil slices and maps; this crate writes `[]` and `{}`
  except where the field is an `Option`. Which fields real clients need as non-null was not tested.
- A JSON array where a nested object is expected is read field by field (serde) and not refused; at the top
  level it is refused. A `null` inside a string map (`Labels: {"a": null}`) is a 400; Go reads it as `""`.
  `ConsoleSize` must have exactly two numbers.
- Inspect: the deprecated top-level network fields (`Bridge`, `Gateway`, `IPAddress`, ...), `Config.MacAddress`
  and `Node` are left out. `/system/df` is the pre-1.52 shape. `/containers/{id}/stats` has no body type.
- `/info`: which fields Testcontainers and Compose read (`ServerVersion`, `OperatingSystem`, `OSType`,
  `MemTotal`, `NCPU`, `Name`, `Labels`, `IndexServerAddress`, `Driver`, `Swarm.LocalNodeState`) is from memory.
- `/_ping`: header names and values are from memory (`Ostype` is how Go writes `OSType`), as is `Content-Length: 0` on HEAD.
- Events: the legacy `status`, `id`, `from` fields are not written. `exec_die` and its `execID`/`exitCode`
  attributes, and `health_status: healthy`, are spelled from memory and S1.
- `X-Registry-Auth`: the standard base64 alphabet and missing padding are accepted too (Docker: URL-safe with
  padding only). Which credential wins when several are set is this crate's order. A bad header is always a
  400; whether Docker ignores a bad header on some routes was not checked. `X-Registry-Config` is from memory.
- Error messages not read from source: `No such image: x`, the name-conflict text, healthcheck messages
  (`Interval in Healthcheck cannot be less than 1ms`), `Unknown character: 'x'` for detach keys,
  `includes invalid characters for a local volume name`, everything about ports.
- Status mapping (400, 401, 403, 404, 409, 304, 500, 501, 503) is Docker's errdefs mapping as remembered.

Parsers
- Binds: errors start `invalid volume specification: '...'` followed by this crate's own reason; Docker's exact
  text was not read. `consistent`, `cached`, `delegated` are accepted and dropped. A one-character volume name
  is refused. Windows paths are detected by a leading `X:\` or `X:/` and refused as unsupported.
- Mounts: `npipe` and `cluster` are refused with this crate's words; `image` mount rules are a guess; a target
  of `/` is refused for every type. Whether a bind source exists is not this crate's question.
- Ports: all messages are this crate's. Port 0 is accepted as a container port. Host port ranges are accepted
  in `HostPort`. Keys with ranges (`80-81/tcp`) are refused (the CLI expands them).
- Signals: numbers are limited to 1 to 64 (Docker accepts any non-zero number); names are Linux's on x86-64
  and arm64, with `RTMIN+n` and `RTMAX-n`.
- Timestamps: a time without a zone is read as UTC (Docker uses the client's local zone); the partial layouts
  `2006-01-02T15` and `2006-01-02T15:04` are not read; more than nine fraction digits are refused (Docker
  truncates). The daemon itself only receives the unix form; the other forms are what the CLI converts.
- Durations: Go's grammar, by hand; no test against Go.
- Id resolution: whole id, then name, then unique prefix. An empty needle is a 404 here (Docker: 400
  `prefix can't be empty`). Docker's own order between a name and a full id was not checked.
- Image name in the events `image` filter: the tag is cut at the last colon after the last slash; Docker
  normalises with the reference library (`docker.io/library/` prefixes), this does not.
- Chunked decoding accepts a bare LF after a chunk size and ignores extensions and trailers; limits (256-byte
  size line, 8 KiB of trailers) are this crate's.
- Frame size bound (16 MiB default) and JSON line bound (1 MiB) are this crate's.

## Not built

- Detecting the detach-key sequence in a stdin stream (only parsing the sequence).
- The tar and stat-header side of `docker cp` (`X-Docker-Container-Path-Stat`).
- `Digest` from doze-oci is not used directly; `Reference` is, for `fromImage` + `tag`.
