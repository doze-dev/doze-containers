# 0008. A light idle VM stays warm; a heavy one sleeps after 60 s

Status: the owner's decision (1 Dec 2026).

## Context

On macOS a VM's memory is the Mac's to get back only in two ways. Virtualization.framework frees a ballooned page
only once macOS has compressed or swapped it, so on a Mac with free memory the balloon returns nothing; stopping
the VM returns everything. Kiri sleeps every idle VM after 60 s: 11 MB at rest, but a start after 300 s idle
costs 439 ms. A warm VM gives a start after idle of about 39 ms and holds about 100-200 MB.

## Decision

- An idle VM that holds more than a fresh VM plus 128 MB (about 230 MB) sleeps after 60 s
  (`--sleep-heavy-secs N|never`).
- A lighter VM keeps the warm window (30 min by default, `--warm-secs`).
- The balloon still runs when macOS has compressed at least 32 MB of the VM.

## Consequences

- After a heavy workload the Mac gets its memory back within about two minutes (6.5 MB against Kiri's 1,609 MB
  in the head-to-head); the next start is cold (about 220 ms; Kiri's cold start 291 ms).
- Light use stays warm: 39 ms after 300 s idle against Kiri's 439 ms, for about 105 MB held.
- Until the heavy sleep fires, a heavy VM holds its peak (1,801 MB against Kiri's 1,609 MB at 60 s).

## Evidence

- [notes/HISTORY.md](../../../../crates/doze-containers/notes/HISTORY.md), "1 Dec, 04:00-06:30: memory back to the
  Mac" and "1 Dec: the heavy-VM sleep is on by default".
- [spikes/e0-containers/engine/memory/REPORT.md](../../../../spikes/e0-containers/engine/memory/REPORT.md), "1 Dec".
- [final-1201 report](../../../../spikes/e0-containers/h2h/results/final-1201/REPORT.md), sections 1 to 3.
