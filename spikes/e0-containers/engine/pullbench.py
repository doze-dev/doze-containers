"""pullbench.py [WORKERS...]: `docker pull` time of postgres:16 (13 layers) and node:22-slim from public ECR with the
engine fetching WORKERS blobs at once (1 is the old serial pull). The image is removed before each pull (its blobs
go with it, so every layer is fetched again). The daemon runs with --no-net: a pull needs no VM. One pull at a time."""
import os, subprocess, sys, time

env = os.environ
IMAGES = ["public.ecr.aws/docker/library/postgres:16", "public.ecr.aws/docker/library/node:22-slim"]
sh = lambda *a: subprocess.run(list(a), capture_output=True, text=True)
print(sh("uptime").stdout.strip(), flush=True)
for workers in [int(w) for w in sys.argv[1:]] or [1, 3, 4, 6]:
    sh("pkill", "-TERM", "-f", "target/release/doze-containersd"); time.sleep(1)
    env["DOZE_CONTAINERS_DAEMON_ARGS"] = f"--no-net --idle-exit-secs never --pull-workers {workers}"
    sh(env["DZC"], "engine", "status")
    for image in IMAGES:
        sh("docker", "rmi", "-f", image)
        t = time.time(); r = sh("docker", "pull", "-q", image); took = time.time() - t
        print(f"workers {workers}: {image.rsplit('/', 1)[-1]:16} {took:5.1f} s {'ok' if r.returncode == 0 else r.stderr[-200:]}"
              f"  ({time.strftime('%H:%M:%S')})", flush=True)
print(sh("uptime").stdout.strip(), flush=True)
