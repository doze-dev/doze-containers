"""smallfiles.py: 1,000 files of 1 KiB written (100 to a directory, as h2h's files section does), timed inside the
container, on a named volume (ext4 on the data disk), in the container's own layer (overlay over the EROFS layers),
and on a tmpfs (the guest's CPU and syscall cost alone, the floor), 5 times each; then what the data disk is mounted
with (/proc/fs/ext4/*/options, through a privileged container). Run with env.sh sourced, the daemon with --no-net."""
import statistics, subprocess

IMG = "public.ecr.aws/docker/library/python:3-alpine"
CODE = r'''
import os, sys, time
root = sys.argv[1]; d = os.path.join(root, "w%d" % os.getpid()); os.makedirs(d)
b = b"a" * 1024; t = time.perf_counter()
for i in range(1000):
    if i % 100 == 0: os.mkdir(os.path.join(d, str(i // 100)))
    with open(os.path.join(d, str(i // 100), "f%d.js" % i), "wb") as f: f.write(b)
print((time.perf_counter() - t) * 1000)
import shutil; shutil.rmtree(d)
'''
sh = lambda *a: subprocess.run(list(a), capture_output=True, text=True)
print(sh("uptime").stdout.strip(), flush=True)
sh("docker", "rm", "-f", "doze-engine-smallfiles"); sh("docker", "volume", "rm", "-f", "doze-engine-smallfiles")
sh("docker", "run", "-d", "--name", "doze-engine-smallfiles", "-v", "doze-engine-smallfiles:/v", "--tmpfs", "/t", IMG, "sleep", "36000")
sh("docker", "exec", "doze-engine-smallfiles", "mkdir", "-p", "/l")
for where, root in (("named volume", "/v"), ("container layer", "/l"), ("tmpfs (floor)", "/t")):
    ms = [float(sh("docker", "exec", "doze-engine-smallfiles", "python3", "-c", CODE, root).stdout.strip() or "nan") for _ in range(5)]
    print(f"{where:16} write 1,000 x 1 KiB: median {statistics.median(ms):.1f} ms {[round(x, 1) for x in ms]}", flush=True)
opts = sh("docker", "run", "--rm", "--privileged", "public.ecr.aws/docker/library/alpine:3.20", "sh", "-c",
          "for f in /proc/fs/ext4/*/options; do echo == $f; tr '\\n' ' ' < $f; echo; done")
print("data disk mount:", opts.stdout.strip()[:600] or opts.stderr.strip()[:200])
sh("docker", "rm", "-f", "doze-engine-smallfiles"); sh("docker", "volume", "rm", "-f", "doze-engine-smallfiles")
print(sh("uptime").stdout.strip(), flush=True)
