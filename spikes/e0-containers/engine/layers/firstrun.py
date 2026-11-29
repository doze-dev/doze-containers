"""firstrun.py [IMAGE CMD...]: what a first run reads costs, by where the image's files are.

Two placements, each after the guest's page cache is dropped (a privileged container writes drop_caches):
  share  the container's own root: EROFS layers on the host, read through the virtio-fs share (today)
  disk   the same files unpacked once onto the guest's data disk (a volume), run by chroot (Kiri's placement)
For each, CMD is timed inside the container (date +%s%N around it), 5 times, cache dropped before each.
Default: postgres:16 running `postgres --version`, and node:22-slim running `node -e 0`. Run with env.sh sourced.
"""
import statistics, subprocess, sys

ALP = "public.ecr.aws/docker/library/alpine:3.20"
CASES = [("public.ecr.aws/docker/library/postgres:16", "postgres --version"),
         ("public.ecr.aws/docker/library/node:22-slim", "node -e 0")]
if len(sys.argv) > 2:
    CASES = [(sys.argv[1], " ".join(sys.argv[2:]))]
sh = lambda *a: subprocess.run(list(a), capture_output=True, text=True)
TIMED = 'a=$(date +%s%N); {cmd} >/dev/null 2>&1; b=$(date +%s%N); echo $(( (b-a)/1000 ))'


def drop():
    r = sh("docker", "run", "--rm", "--privileged", ALP, "sh", "-c", "sync; echo 3 > /proc/sys/vm/drop_caches")
    if r.returncode: raise SystemExit("cannot drop caches: " + r.stderr)


print(sh("uptime").stdout.strip(), flush=True)
for image, cmd in CASES:
    sh("docker", "pull", "-q", image)
    vol = "doze-engine-firstrun-" + image.rsplit("/", 1)[-1].replace(":", "-")
    sh("docker", "volume", "rm", "-f", vol)
    # Unpack the image's root onto the data disk once (tar of the root, without the kernel's file systems).
    r = sh("docker", "run", "--rm", "-v", f"{vol}:/copy", "--entrypoint", "sh", image, "-c",
           "tar -C / --exclude=./proc --exclude=./sys --exclude=./dev --exclude=./copy -cf - . | tar -C /copy -xf -; mkdir -p /copy/proc /copy/dev /copy/sys")
    if r.returncode: print("unpack failed", r.stderr[-300:]); continue
    share, disk = [], []
    for _ in range(5):
        drop()
        r = sh("docker", "run", "--rm", "--entrypoint", "sh", image, "-c", TIMED.format(cmd=cmd))
        share.append(int(r.stdout.strip() or 0) / 1000)
        drop()
        r = sh("docker", "run", "--rm", "--privileged", "-v", f"{vol}:/r", "--entrypoint", "sh", image, "-c",
               "mount -t proc proc /r/proc; mount --bind /dev /r/dev; chroot /r sh -c '" + TIMED.format(cmd=cmd).replace("'", "") + "'")
        disk.append(int((r.stdout.strip() or "0").splitlines()[-1]) / 1000)
    print(f"{image} `{cmd}` after drop_caches, ms: share median {statistics.median(share):.0f} {[round(x) for x in share]}"
          f" | data disk median {statistics.median(disk):.0f} {[round(x) for x in disk]}", flush=True)
    sh("docker", "volume", "rm", "-f", vol)
print(sh("uptime").stdout.strip(), flush=True)
