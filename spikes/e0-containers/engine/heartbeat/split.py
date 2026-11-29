"""split.py: after 12 s idle, where do the extra milliseconds go? The same run three ways, alternating, 6 times each:
the docker CLI (`docker run --rm alpine true`), the API straight from this process over the socket (create, attach-free
start, wait, delete: no CLI launched), and a launch of the docker CLI that asks nothing (`docker --version`)."""
import http.client, json, os, socket, statistics, subprocess, time

env = os.environ; SOCK = env["DOZE_CONTAINERS_RUN"] + "/docker.sock"; IMG = "public.ecr.aws/docker/library/alpine:3.20"


class U(http.client.HTTPConnection):
    def connect(self):
        self.sock = socket.socket(socket.AF_UNIX); self.sock.connect(SOCK)


def api(method, path, body=None):
    c = U("d"); c.request(method, path, json.dumps(body) if body else None, {"Content-Type": "application/json"})
    r = c.getresponse(); data = r.read(); c.close(); return r.status, data


def by_api():
    t = time.perf_counter()
    _, d = api("POST", "/v1.47/containers/create", {"Image": IMG, "Cmd": ["true"]}); cid = json.loads(d)["Id"]
    api("POST", f"/v1.47/containers/{cid}/start"); api("POST", f"/v1.47/containers/{cid}/wait"); api("DELETE", f"/v1.47/containers/{cid}")
    return (time.perf_counter() - t) * 1000


def by_cli():
    t = time.perf_counter(); subprocess.run(["docker", "run", "--rm", IMG, "true"], capture_output=True); return (time.perf_counter() - t) * 1000


def cli_only():
    t = time.perf_counter(); subprocess.run(["docker", "--version"], capture_output=True); return (time.perf_counter() - t) * 1000


print(subprocess.run(["uptime"], capture_output=True, text=True).stdout.strip())
for name, f in (("docker CLI run", by_cli), ("API run, no CLI", by_api), ("docker --version", cli_only)):
    warm = [f() for _ in range(5)]
    idle = []
    for _ in range(6):
        time.sleep(12); idle.append(f())
    print(f"{name:18} warm {statistics.median(warm):.0f} ms | after 12 s {statistics.median(idle):.0f} ms {[int(x) for x in idle]}", flush=True)
print(subprocess.run(["uptime"], capture_output=True, text=True).stdout.strip())
