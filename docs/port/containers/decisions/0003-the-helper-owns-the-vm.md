# 0003. On macOS a helper owns the VM and outlives the daemon

Status: taken while building (29 Nov 2026), for the owner to confirm. STATUS.md lists "one more process on macOS"
as an open architecture question.

## Context

PLAN 4.2 asks for zero processes of ours while idle and for a warm window after the last container, so the next
start does not boot a VM. A Virtualization.framework VM lives inside the process that created it. If the daemon
held the VM, it would have to stay for the whole warm window (about 7 MB for 30 minutes).

## Decision

A Swift helper, `doze-vmm` (`crates/doze-containers/vmm/vmm.swift`), one per VM, creates and holds the VM. A
daemon that exits idle hands the helper the VM's sleep deadline; at the deadline the helper asks the agent to shut
down. A daemon that starts finds the helper by `RUN/vmm.lock` and takes the VM over. The helper is on no byte
path: it hands vsock connections to the daemon as descriptors (decision 0011).

## Consequences

- With nothing running and nothing published, the daemon exits and the VM keeps its warm window.
- macOS shows one more process than Kiri while the VM is up (3 against 2 in the head-to-head): the helper, about
  9 MB footprint.
- Only the helper needs the `com.apple.security.virtualization` entitlement. It re-executes itself once to be its
  own "responsible process"; how that behaves when notarised is not tested.
- On a Linux host the same trait (`Vmm`) is a child agent instead (decision 0012).

## Evidence

- [notes/HISTORY.md](../../../../crates/doze-containers/notes/HISTORY.md), "Decisions the owner may want to change"
  and "What hooking into Doze will need".
- [final-1201 report](../../../../spikes/e0-containers/h2h/results/final-1201/REPORT.md), section 1: footprint with
  the VM up, daemon 6.5 MB, helper 9.1 MB, VM 89.0 MB; 3 processes against Kiri's 2.
