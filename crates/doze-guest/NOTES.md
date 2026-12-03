# doze-guest: notes

The guest agent of Doze Containers: process 1 in the VM, or `doze-guest --host` on a Linux host, and the container
runtime.

- The design as it is now: [../doze-containers/ARCHITECTURE.md](../doze-containers/ARCHITECTURE.md).
- Why each major choice was made: [docs/port/containers/decisions/](../../docs/port/containers/decisions/README.md).
- What is built and how it was checked: [docs/port/containers/STATUS.md](../../docs/port/containers/STATUS.md).
- The dated working notes, unchanged and with their line numbers: [notes/HISTORY.md](notes/HISTORY.md). It holds
  the transport, the data disk, networking, every `unsafe` block, the security notes, Rosetta, bind mounts, file
  copy and the host mode. Its "Not verified" list is long and partly older than the stream sessions; read it there.
