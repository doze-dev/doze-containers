"""night_fileevents.py: a Mac directory bound into a container that watches it with inotifyd; files edited on the Mac;
how long until the container hears each (or that it never does)."""
import os, subprocess, tempfile, time
sh = lambda *a: subprocess.run(list(a), capture_output=True, text=True)
d = tempfile.mkdtemp(prefix="doze-engine-watch-", dir="/private/tmp"); open(os.path.join(d, "a.txt"), "w").write("a\n")
N = "doze-engine-watch"; sh("docker", "rm", "-f", N)
print(sh("docker", "run", "-d", "--name", N, "-v", f"{d}:/w", "public.ecr.aws/docker/library/alpine:3.20", "inotifyd", "-", "/w").stderr)
time.sleep(3)
for i in range(5):
    before = sh("docker", "logs", N).stdout.count("\n")
    t = time.time(); open(os.path.join(d, "a.txt"), "a").write(f"{i}\n")
    while time.time() - t < 20 and sh("docker", "logs", N).stdout.count("\n") == before:
        time.sleep(0.1)
    after = sh("docker", "logs", N).stdout.count("\n")
    print(f"edit {i}: {'heard after %.1f s' % (time.time() - t) if after > before else 'NOT heard in 20 s'}", flush=True)
print("container's log:", sh("docker", "logs", N).stdout[-300:])
print("daemon's log:", [l for l in open(os.environ.get("DOZE_CONTAINERS_LOG", os.environ["DOZE_CONTAINERS_RUN"] + "/daemon.log")).read().splitlines() if "file-events" in l][-5:])
sh("docker", "rm", "-f", N)
