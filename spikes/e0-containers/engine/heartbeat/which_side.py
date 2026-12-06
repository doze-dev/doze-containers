"""which_side.py: which kind of steady activity removes the start penalty after 12 s of idle? For each variant a
loop runs one command every second in the background (nothing for "none"), and `docker run --rm alpine true` is
timed warm (x5) and after 12 s with no run (x8). The helper's own heartbeat is off. Load: one run at a time; the
background loop is one short command a second."""
import json, os, socket, statistics, subprocess, sys, threading, time

env = os.environ
IMG = "public.ecr.aws/docker/library/alpine:3.20"
VARIANTS = {
    "none": None,
    "daemon only (docker version)": ["docker", "version", "--format", "{{.Server.Version}}"],
    "daemon and helper (dzc-test engine status)": [env["DZC"], "engine", "status"],
    "daemon, agent (docker stats --no-stream, one container)": ["docker", "stats", "--no-stream"],
    "daemon, agent (docker top of one container)": ["docker", "top", "doze-engine-tick"],
    "the docker CLI alone, no server (docker -H nowhere version)": ["docker", "--host", "unix:///tmp/doze-nowhere.sock", "version"],
    "the daemon alone, no CLI (curl /_ping on docker.sock)": ["curl", "-s", "--unix-socket", env["DOZE_CONTAINERS_RUN"] + "/docker.sock", "http://d/_ping"],
    "daemon and agent, no CLI (curl top: the agent's `top`)": ["curl", "-s", "--unix-socket", env["DOZE_CONTAINERS_RUN"] + "/docker.sock", "http://d/containers/doze-engine-tick/top"],
    "daemon and agent, no CLI (curl stats: the agent's `stats`)": ["curl", "-s", "--unix-socket", env["DOZE_CONTAINERS_RUN"] + "/docker.sock", "http://d/containers/doze-engine-tick/stats?stream=false"],
}


def admin(req):
    s = socket.socket(socket.AF_UNIX); s.settimeout(5); s.connect(env["DOZE_CONTAINERS_RUN"] + "/vmm.sock")
    s.sendall((json.dumps(req) + "\n").encode()); s.recv(4096); s.close()


def run():
    t = time.perf_counter(); r = subprocess.run(["docker", "run", "--rm", IMG, "true"], capture_output=True, timeout=120)
    return (time.perf_counter() - t) * 1000 if r.returncode == 0 else float("nan")


subprocess.run([env["DZC"], "engine", "wake"], capture_output=True)
try:
    admin({"op": "heartbeat", "every_ms": 0, "request": "none"})
except OSError as e:
    print("no heartbeat op:", e)
subprocess.run(["docker", "rm", "-f", "doze-engine-tick"], capture_output=True)
subprocess.run(["docker", "run", "-d", "--name", "doze-engine-tick", IMG, "sleep", "100000"], capture_output=True)
print(subprocess.run(["uptime"], capture_output=True, text=True).stdout.strip(), flush=True)
for name in sys.argv[1:] or list(VARIANTS):
    cmd = VARIANTS[name]; stop = threading.Event()
    def loop():
        while not stop.is_set():
            subprocess.run(cmd, capture_output=True); stop.wait(1)
    if cmd: threading.Thread(target=loop, daemon=True).start()
    warm = [run() for _ in range(5)]
    idle = []
    for _ in range(8):
        time.sleep(12); idle.append(run())
    stop.set(); time.sleep(1.5)
    print(f"{name:55} warm {statistics.median(warm):.0f} ms | after 12 s {statistics.median(idle):.0f} ms {[int(x) for x in idle]}", flush=True)
subprocess.run(["docker", "rm", "-f", "doze-engine-tick"], capture_output=True)
print(subprocess.run(["uptime"], capture_output=True, text=True).stdout.strip(), flush=True)
