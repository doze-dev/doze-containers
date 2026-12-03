# 0013. Crash safety: two files per container record

Status: taken while building (29 Nov 2026), for the owner to confirm.

## Context

A container's record changes at create, start, exit and removal. A full flush on macOS (F_FULLFSYNC) costs
5-20 ms per `docker run`. An unflushed rename over a flushed record could leave it torn after a power cut.

## Decision

- `containers/<id>.json` is written with a full flush and never replaced without one.
- The moves not worth a flush (a start, an exit) go to a second file, `<id>.run`, written without a flush.
- A `--rm` container's record and its anonymous volumes stay in memory only: after a power cut such a container
  is simply gone.
- The same idea elsewhere: networks in `net.json` (flushed), endpoints in `net.run`; the event log keeps
  container ids, not states, and promises sequence numbers to disk 4,096 at a time so none repeats; blobs are
  staged in their own directory and renamed; conversions are staged under `.convert-` names cleared at start.

## Consequences

- A warm `docker run --rm alpine true` costs no full flush on its path (postgres's first run went from 79 to 61 ms
  when its anonymous volume's three flushes went).
- After a power cut a container may come back in the phase last flushed; the engine reconciles it with the
  agent's `list` at the next wake.

## Evidence

- [notes/HISTORY.md](../../../../crates/doze-containers/notes/HISTORY.md), "Decisions the owner may want to change";
  "1 Dec, 04:00-06:30", item 3; "Linux host, second session", "Kills and power cuts on kernel 6.8" (20 kills per
  operation and target, 5 power cuts, every acknowledged record and blob there).
- [STATUS.md](../STATUS.md), "Found on the way": a blob staged in another directory could be lost to a power cut.
