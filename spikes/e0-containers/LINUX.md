# E0 on Linux: instructions, and what machine to use

**Not run yet.** The Linux engine is native (no VM; PLAN 4.3), so what E0 needs from Linux is: (1) baselines from today's engines to set the
"within 50 ms of native" gate, and (2) a list of what the kernel, the distribution and the user session allow a rootless engine to do. The
scripts were written on a Mac; fix what does not run and say so.

## The test machine (the Mac mini equivalent)

A small x86-64 mini PC: a recent AMD Ryzen 7 or Intel Core Ultra, **32 GB of RAM**, a 1 TB NVMe disk, wired Ethernet. Makers sell these in
the range of a few hundred dollars (my estimate, not looked up). Run **Ubuntu 24.04 LTS desktop on the bare metal**, and use KVM (libvirt or
Multipass) for the other distributions in the matrix below, which is why the RAM matters. An 8 GB box is too small for that.

- **Why a physical machine at all:** for a real desktop session. Rootless containers depend on the user's systemd session, cgroup delegation and
  the desktop (tray, packaging, sandboxed package formats). A cloud VM covers CI-style runs for cents, but not those.
- **A second architecture is optional but worth it:** Linux on arm64 ships too. A Raspberry Pi 5 with 16 GB, or an arm64 mini PC, is enough.
- **Until you have one:** any small Linux cloud VM (Hetzner, AWS) can run steps 1 to 4 below. Do not use one for the desktop checks.

## What to record

Run `./collect-info.sh <label>` first: kernel, distribution, cgroup version and delegation, user-namespace limits, AppArmor and SELinux, `subuid`,
systemd, Docker and Podman versions, the filesystem and disk type. It writes `results/machine-<label>.txt`.

## Steps

1. **A stopped service restarted** (the baseline the Linux engine is judged by). Install Docker (`sudo apt install docker.io`, add your user to
   the `docker` group) and run `python3 x2_wake.py /var/run/docker.sock <label>-docker 15 6 valkey,nginx,postgres,node`, then
   `python3 x2d_knee.py /var/run/docker.sock <label>-docker 2 valkey`.
2. **The same with rootless Podman** (`sudo apt install podman`, then `systemctl --user start podman.socket`; the socket is
   `$XDG_RUNTIME_DIR/podman/podman.sock`). Run the same two scripts with that socket and label `<label>-podman`.
3. **Native process baseline:** `python3 native_wake.py` and `x2e_native_gaps.py` (they need `DOZE_XP_VALKEY` pointing at a `valkey-server`
   binary; see REPORT.md). The Linux engine's gate is within 50 ms of this.
4. **Bind mounts and ports:** `python3 x3_mounts.py /var/run/docker.sock <label>-docker 3` and `python3 x5_ports.py /var/run/docker.sock <label>-docker`.
5. **What a rootless runtime may do on this machine** (the E2 feasibility questions). Write down the result of each:
   ```
   unshare --user --map-root-user --pid --fork --mount-proc true && echo userns-ok
   cat /proc/sys/user/max_user_namespaces
   sysctl kernel.apparmor_restrict_unprivileged_userns          # Ubuntu 24.04 blocks unprivileged user namespaces for unconfined programs by default
   cat /sys/fs/cgroup/user.slice/user-$UID.slice/user@$UID.service/cgroup.controllers    # which controllers the user may use (memory, cpu, pids?)
   grep "^$USER:" /etc/subuid /etc/subgid; command -v newuidmap newgidmap
   unshare -Urm sh -c 'mkdir -p /tmp/o/{l,u,w,m} && mount -t overlay overlay -o lowerdir=/tmp/o/l,upperdir=/tmp/o/u,workdir=/tmp/o/w /tmp/o/m && echo overlay-in-userns-ok'
   ```
6. **The distribution matrix.** Repeat step 5 and `collect-info.sh` on **Ubuntu 24.04 LTS, Fedora (latest), Debian stable and one rolling
   distribution (Arch)**, in VMs on the same machine. Fedora is the one that tells you about SELinux; Ubuntu 24.04 about AppArmor.
7. **Desktop checks (bare metal only):** is there a system tray (GNOME has none by default)? Does a `.deb` and an `.rpm`, and an AppImage or Flatpak,
   get at a user socket? Does an existing Docker on the same machine conflict with a user-socket engine?

## Clean up

`docker rm -f $(docker ps -aq --filter label=dev.doze.xp=1)`, and `podman rm -f` the same way. Send `results/` and your notes to the owner.
