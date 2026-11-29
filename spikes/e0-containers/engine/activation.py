#!/usr/bin/env python3
"""activation.py: socket activation, simulated. This process binds the Docker socket itself (as launchd or systemd
would hold it while nothing of ours runs), and starts the daemon with that listening socket as its standard input
(`--inherit`) only when a client connects; a bare `docker version` and `docker run` then work with no daemon
having been started by hand. In the product the holder is launchd (`inetdCompatibility`, Wait=true) or systemd
(`Accept=no`, `StandardInput=socket`)."""
import os, select, socket, subprocess, sys, time
here = os.path.dirname(os.path.abspath(__file__))
env = dict(os.environ)
for line in subprocess.run(["bash", "-c", f"source {here}/env.sh && env"], capture_output=True, text=True).stdout.splitlines():
    k, _, v = line.partition("=")
    if k.startswith("DOZE_") or k == "DZC": env[k] = v
run = env["DOZE_CONTAINERS_RUN"] + "-act"; os.makedirs(run, exist_ok=True)
subprocess.run(["pkill", "-f", "doze-containers[d] .*--inherit"])
path = run + "/docker.sock"
if os.path.exists(path): os.unlink(path)
listener = socket.socket(socket.AF_UNIX); listener.bind(path); listener.listen(64)
client = subprocess.Popen(["bash", "-c", "docker version --format '{{.Server.Version}}' && docker run --rm public.ecr.aws/docker/library/alpine:3.20 echo activated"],
                          env=dict(env, DOCKER_HOST="unix://" + path), stdout=subprocess.PIPE, text=True)
t = time.perf_counter()
select.select([listener], [], [], 30)          # a client is waiting: now, and only now, the daemon is started
daemon = subprocess.Popen([os.path.dirname(env["DZC"]) + "/doze-containersd", "--inherit", "--data", env["DOZE_CONTAINERS_DATA"], "--run", run,
                           "--assets", env["DOZE_CONTAINERS_ASSETS"], "--idle-exit-secs", "5"], stdin=listener.fileno())
out = client.communicate(timeout=120)[0]
print(out.strip()); print(f"first answer {(time.perf_counter() - t) * 1000:.0f} ms after the client connected (daemon start, VM boot and the run included)")
ok = "activated" in out
code = daemon.wait(timeout=60)                 # idle: it exits by itself, and the socket is still ours to hold
print("the daemon exited by itself when idle:", code == 0, "| the socket is still held:", os.path.exists(path))
subprocess.run([env["DZC"], "engine", "stop"], env=dict(env, DOZE_CONTAINERS_RUN=run), capture_output=True)
subprocess.run(["pkill", "-f", f"doze-vm[m] --run {run}"]); subprocess.run(["pkill", "-f", f"doze-containers[d] .*{run}"])
print("ACTIVATION:", "ok" if ok and code == 0 else "FAILED"); sys.exit(0 if ok else 1)
