# A VM's network must not break the Mac's

> **Correction, 30 Nov 00:20: the VM explanation is not supported.** During an agreed freeze (no VM of ours started,
> stopped or running with a network device from 23:58) the Mac kept dropping: 00:00–00:01, 00:05–00:08 and 00:10–00:11,
> with no InternetSharing and no vmenet, the Wi-Fi associated at about −66 dBm, and `en0` without a DHCP lease
> (self-assigned 169.254.101.167) or on a different network (192.168.0.100, then 192.168.1.7 after the owner rebooted the
> router at about 00:05). The signature points at DHCP and the router, as the coordinating session concluded. The
> afternoon's timing correlation with VM starts and stops stands as a correlation only. What follows is kept as the
> record of the investigation and as a test worth running once (a VM start and stop must not disturb the host), not as a
> known product bug.
>
> Overnight confirmation: the drops went on from about 02:30 to 03:15 and from 07:20 to 09:15 on 30 Nov with no NAT VM
> of ours (no InternetSharing, no vmenet) at any point.

Status: found 2026-11-29, likely cause identified, not yet reproduced on purpose. An engine design item for the macOS
substrate (PLAN 4.3) and a gate for every build. Evidence: `target-mine/dnswatch/` in the `wt-cutover` worktree (a
watcher's log, not committed) and the head-to-head harness's VM event log
(`spikes/e0-containers/h2h/results/dry/vm_events.json`).

## What happened

The owner's Mac (macOS 27.0, Wi-Fi only) lost its default gateway every 12 to 17 minutes for 2 to 5 minutes at a time,
from the afternoon into the night, while containers work ran. During an episode Wi-Fi (`en0`) stayed "active" with its
address and default route, yet the router did not answer a ping and every name lookup failed; four episodes recovered by
themselves, the rest when the owner turned Wi-Fi off and on. The owner's second Mac, in the same house on the same Wi-Fi,
never dropped.

Episodes observed by a probe in another session, against VM starts and stops recorded by the head-to-head harness:

| Episode began | VM activity just before |
|---|---|
| 20:51:53 | Doze VM stops at 20:46:19 to 21 and 20:52:58 |
| 21:03:50 | Kiri VM stop and start, 21:02:50 to 59 |
| 21:19:30 | Colima (profile `doze-h2h`, vz) stop and start, 21:18:12 to 26 |
| 21:34:07 | Podman machine stop and start, 21:32:03 to 07 |
| 21:46:59 | Kiri stop 21:45:45, Doze start 21:45:49, Doze stop 21:46:31 |
| 22:02 to 23:35 (six more) | engine experiments restarting the daemon and VM, one with a 15-minute warm window |

Every episode began 0.5 to 2 minutes after a VM with a Virtualization.framework NAT device started or stopped, whatever
the product. configd logged a `vmenet` detach as the network was rebuilt.

## Later evidence, from a watcher that records the router's ARP entry at each failure

- At 23:34:01, during an episode, the Mac's ARP entry for its router (192.168.1.1) was `(incomplete) on bridge100`:
  for a moment the Mac was looking for its Wi-Fi router on the VMs' bridge. That is a concrete sign that the vmnet
  reconfiguration disturbs the host's own routing, not only the VMs'.
- The last NAT VM was stopped at 23:37:46; InternetSharing exited at 23:38:42; an episode began at 23:38:56 and lasted
  until about 23:57 with no VM of any kind attached (router ARP entry gone: "no entry"). So an episode, once triggered by
  a detach, does not need a running VM to continue; it ends by itself after minutes, or when Wi-Fi is turned off and on.

## Episodes that do not fit (added 23:59)

Two episodes had no vmnet attach or detach of ours before them: 23:33:03 (one NAT VM had been running unchanged since
22:23, InternetSharing's pid unchanged; only the engine daemon was being restarted, which creates no interface) and
23:45:27 (no NAT VM and no InternetSharing at all; a VM with no network device had started 36 s before). Another
session installed a new build of doze's own `netd` (the `.doze` name service) at 23:31:40 and is checking it as a
suspect. So the VM-churn explanation is strong for the afternoon's episodes but does not account for all of them; the
cause may be two things, or something both touch (the host's routing as InternetSharing and a resolver change rebuild
it). Treat the options below as conditional on confirming it.

## The suspect

`VZNATNetworkDeviceAttachment` is vmnet's shared mode: macOS's `InternetSharing` provides NAT, DHCP on 192.168.64.0/24
and packet-filter rules, and each VM adds a `vmenetN` interface to `bridge100` when it starts and removes it when it stops.
On this Mac, an attach or detach appears to disturb the primary interface's path to the router for minutes. Not known: why
this Mac and not the other (macOS version? Wi-Fi hardware or driver? the number of VMs and interfaces? `InternetSharing`
having run for days?), and whether a VM that is merely running, with no attach or detach, ever triggers it.

Doze, Kiri, Colima (vz) and Podman (krunkit) all use this path. So the problem is not ours alone, but a product that
sleeps and wakes its VM, as Doze does by design (PLAN 4.2), would hit it on every wake and every sleep.

## Options for the engine

| Option | What it is | Cost |
|---|---|---|
| One long-lived NAT attachment | The VM is not stopped for sleep; it is paused or kept with its device, so `vmenet` attaches once per login | gives up the "zero when idle" promise unless pause holds no memory; contradicts PLAN 4.2's measured finding that pause keeps memory |
| A VM kept for the session, containers asleep inside it | Containers sleep (freeze, stop); the VM stays up with its NAT device; the balloon returns memory | about 100 to 150 MB while idle instead of zero; the warm-window "stop the VM" step becomes rare (logout, memory pressure) |
| No vmnet: a file-handle network with our own NAT | `VZFileHandleNetworkDeviceAttachment` with a socketpair; the helper does user-space NAT (as gvisor-tap-vsock or slirp do), so macOS's InternetSharing is never involved | a user-space network stack to own; throughput and connection rate to measure against vmnet (Kiri's ports note says vsock is several times slower than vmnet under VZ) |
| Host-only vmnet plus our own NAT | vmnet host mode (no InternetSharing) and outbound traffic relayed by the helper | needs a vmnet entitlement or privileged helper; to be checked |
| One persistent vmenet across VMs | if vmnet allows an interface to outlive the VM using it | not known to be possible with VZ |

To decide, measure each with the owner's permission (not on the owner's Mac while he works: the measurement itself
breaks his Wi-Fi): whether the host's gateway is lost on attach, on detach, or both; whether it depends on the number of
attaches since boot; whether a file-handle network avoids it; and the throughput, connection rate and wake time of each
option. A second Mac, or this one with the owner's agreement and nothing else running, is needed.

## Rules until then

- On the owner's Mac: no VM with a NAT device is started or stopped in a loop. Test VMs use no network device
  (`--no-net`, `DOZE_NO_NET=1`) unless the test is about networking, and a networking test keeps one VM up for all its
  checks.
- A gate for every engine build, once the decision is made: start and stop the VM 20 times while a probe pings the
  router every second; any lost ping fails the build.
