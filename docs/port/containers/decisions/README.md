# Doze Containers: decision records

One record per major choice in the engine: the context, the decision, its consequences and the evidence. The
design as it is now is in [crates/doze-containers/ARCHITECTURE.md](../../../../crates/doze-containers/ARCHITECTURE.md);
what is built is in [STATUS.md](../STATUS.md). A record whose status says "for the owner to confirm" was taken
while building and stands until the owner says otherwise.

| # | Decision | Status |
|---|---|---|
| [0001](0001-our-own-engine.md) | Our own engine: no Docker engine, containerd or runc | owner's direction |
| [0002](0002-threads-and-our-own-http.md) | Threads and blocking I/O, and our own HTTP/1.1 server | for the owner to confirm |
| [0003](0003-the-helper-owns-the-vm.md) | On macOS a helper owns the VM and outlives the daemon | for the owner to confirm |
| [0004](0004-one-socket-two-protocols.md) | One socket for the control protocol and the Docker API, told apart by the first byte | for the owner to confirm |
| [0005](0005-layers-as-erofs-files-on-a-share.md) | One EROFS image per layer, stacked with overlayfs, delivered as files of a read-only virtio-fs share | for the owner to confirm |
| [0006](0006-our-own-erofs-writer.md) | Our own EROFS writer | for the owner to confirm |
| [0007](0007-our-own-ext4-formatter.md) | Our own ext4 formatter | owner, 29 Nov |
| [0008](0008-heavy-idle-vm-sleeps.md) | A light idle VM stays warm; a heavy one sleeps after 60 s | owner, 1 Dec |
| [0009](0009-sleep-is-a-shutdown.md) | Sleep is a shutdown, not a saved VM | for the owner to confirm |
| [0010](0010-published-ports-nat-budget-and-dial-port.md) | Published ports on macOS: NAT under a budget, the rest by dial-port sessions | for the owner to confirm |
| [0011](0011-descriptor-handover-and-stream-sessions.md) | Descriptor handover and framed stream sessions replace the copying bridges | for the owner to confirm |
| [0012](0012-linux-host-mode.md) | The Linux host mode: no VM, and its networks and ports | no VM: plan; the rest for the owner to confirm |
| [0013](0013-two-files-per-container-record.md) | Crash safety: two files per container record | for the owner to confirm |
| [0014](0014-no-retry-on-the-wake-path.md) | Nothing on a wake path retries by itself, with one exception | rule: plan and D20; exception for the owner to confirm |
| [0015](0015-no-credentials-kept.md) | The engine keeps no registry credentials | decided with the owner's brief for E3 |
| [0016](0016-buildkit-relayed-to-a-managed-builder.md) | BuildKit builds are relayed to an upstream buildkitd the engine runs | option A, owner, 7 Dec |
| [0017](0017-the-vms-names-resolved-by-the-mac.md) | The VM's names are resolved by the Mac, over vsock | coordinator, 7 Dec |
| [0018](0018-the-vms-uplink-from-its-first-moment.md) | The VM's uplink from its first moment: a kept Ethernet address and the last lease on the command line | for the owner to confirm |
| [0019](0019-udp-ports-wake-and-hold-the-first-datagram.md) | A sleeping container's UDP port stays held, wakes it, and delivers the datagram that woke it | for the owner to confirm |
| [0020](0020-memory-and-cpus-on-demand.md) | Memory and CPUs on demand: a high ceiling, memory added in blocks as containers need it, four fifths of the cores unless set (changed 2026-12-23) | built; the way memory grows for the owner to confirm |
| [0021](0021-the-data-disk-grows.md) | The data disk grows while the VM runs, and says when it is nearly full | built |
| [0022](0022-the-macs-loopback-from-a-container.md) | A container reaches the Mac's loopback through `host.docker.internal`, carried by the helper | coordinator, 8 Dec |
| [0023](0023-a-name-for-every-container.md) | Every container has a `.doze` name, its own ports reached through the engine; the web port found at the first connection; label names by the zone's rule; an exact index | coordinator, 8 Dec |
| [0024](0024-the-doze-zone-from-a-container.md) | A container reaches `.doze` names (198.19.0.0/17) through the helper, from the Mac | N2, 9 Dec |
| [0025](0025-a-doze-name-on-the-macs-loopback-is-the-router.md) | A `.doze` name the Mac resolves to its loopback (names on, the Mac not set up) is the router in a container, so 0022 carries it | reachability step 2, 12 Dec |
| [0026](0026-udp-from-a-container-to-the-mac-and-by-name.md) | UDP from a container reaches the Mac's loopback and `.doze` names through the helper (request version 3, the destination kept in the connection's mark), and a container's UDP ports are reached by name | reachability step 8, 13 Dec |

Smaller choices taken while building have no record of their own; they are listed in STATUS.md ("Decisions taken
while building") and in [notes/HISTORY.md](../../../../crates/doze-containers/notes/HISTORY.md), "Decisions the
owner may want to change": the HTTP transport supplied by the engine and not in `doze-oci`;
`host.docker.internal` as the VM's router (its loopback road is 0022); the daemon staying while a container runs (each holds its listeners); the engine naming
anonymous volumes; the data disk's 64 MiB journal; large folios and the early write-out of the data disk; logs cut
into lines on the host with a 512 MiB bound; the image id as the config digest; per-container sleep only by label;
restart policy `always` starting with the VM; the waking page; the wake beginning at `create`.

To add a record: the next number, a short slug, the four sections, and a line here.
