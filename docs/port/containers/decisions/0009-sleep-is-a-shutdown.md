# 0009. Sleep is a shutdown, not a saved VM

Status: taken while building (1 Dec 2026), for the owner to confirm (STATUS.md, "Taken here, for the owner to
confirm").

## Context

When the VM sleeps it could be shut down (the next start boots it) or saved to disk with
Virtualization.framework's save and restore (the next start restores it). `validateSaveRestoreSupport()` accepts
the helper's exact configuration on macOS 27. A restore needs the same machine identifier, and its file is
encrypted with a key tied to the host.

## Decision

The VM's sleep is a shutdown: the agent ends, the VM stops, the next start is a cold boot. The save and restore
prototype (`spikes/e0-containers/save/`) is kept for the record and not built into the engine.

## Consequences

- A restored VM holds the guest's whole configured memory: 2,116-2,119 MB for a 2 GiB guest against 88 MB after a
  cold boot, flat after 2 minutes, and the balloon gives none of it back. It would be past the heavy threshold
  (decision 0008) at once.
- A restore is slower than a boot: 264-301 ms to the agent's greeting against 183-227 ms.
- Containers do not survive a sleep. Today that costs nothing: the VM sleeps only with nothing running.

## Evidence

- [notes/HISTORY.md](../../../../crates/doze-containers/notes/HISTORY.md), "1 Dec, 12:15-12:35: saving the VM to disk
  instead of shutting it down" (n = 10).
- [EXPERIMENTS.md](../EXPERIMENTS.md), finding 6 (26 Nov harness: 2,135 MB after a restore of a 2 GB guest).
