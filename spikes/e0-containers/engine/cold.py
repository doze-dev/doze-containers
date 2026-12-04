"""cold.py [VARIANT...]: cold `docker run --rm alpine:3.20 true` (VM stopped before each), 10 per variant, the total
and the engine's stage breakdown (the daemon's "cold start stages" line). A variant is LABEL=CPUS/MEMORY_MB/EXTRA
(EXTRA: kernel options added through DOZE_VMM_CMDLINE_EXTRA, `+` for spaces). The daemon and helper run at nice 0
(this script must not be niced); one VM start per 10 s at most; each run waits for a 1-minute load under 4."""
import os, re, statistics, subprocess, sys, time

env = dict(os.environ); RUN = env["DOZE_CONTAINERS_RUN"]; DZC = env["DZC"]
IMG = "public.ecr.aws/docker/library/alpine:3.20"
VARIANTS = sys.argv[1:] or ["base=4/2048/", "rcu=4/2048/rcupdate.rcu_expedited=1", "swiotlb=4/2048/swiotlb=noforce",
                            "both=4/2048/rcupdate.rcu_expedited=1+swiotlb=noforce", "small=2/1024/"]
sh = lambda *a, **k: subprocess.run(list(a), capture_output=True, text=True, **k)


def restart(cpus, mem, extra):
    sh(DZC, "engine", "stop")
    sh("pkill", "-TERM", "-f", f"doze-containers[d] .*--run {RUN}( |$)"); time.sleep(2)
    e = dict(env); e["DOZE_CONTAINERS_DAEMON_ARGS"] = f"--idle-exit-secs never --cpus {cpus} --memory {mem} --reclaim-idle-secs never"
    e["DOZE_VMM_CMDLINE_EXTRA"] = extra
    subprocess.run([DZC, "engine", "status"], capture_output=True, env=e)
    return e


def stages_after(mark):
    text = open(os.environ.get("DOZE_CONTAINERS_LOG", os.environ["DOZE_CONTAINERS_RUN"] + "/daemon.log"), errors="replace").read()[mark:]
    lines = [l for l in text.splitlines() if l.startswith("cold start stages:")]
    if not lines: return {}
    return {name.strip(): float(ms) for name, ms in re.findall(r"([^;:]+?) ([0-9.]+) ms;", lines[-1].split(":", 1)[1])}


print(sh("uptime").stdout.strip(), flush=True)
for variant in VARIANTS:
    label, spec = variant.split("=", 1); cpus, mem, extra = spec.split("/", 2); extra = extra.replace("+", " ")
    e = restart(cpus, mem, extra)
    sh("docker", "pull", "-q", IMG, env={**e, "DOCKER_HOST": "unix://" + RUN + "/docker.sock"})
    totals, stages = [], {}
    last_start = 0.0
    for _ in range(10):
        sh(DZC, "engine", "stop")
        time.sleep(max(0, 10 - (time.time() - last_start)))
        while os.getloadavg()[0] >= 4: time.sleep(5)
        mark = os.path.getsize(os.environ.get("DOZE_CONTAINERS_LOG", os.environ["DOZE_CONTAINERS_RUN"] + "/daemon.log"))
        last_start = time.time(); t = time.perf_counter()
        r = sh("docker", "run", "--rm", IMG, "true", env={**e, "DOCKER_HOST": "unix://" + RUN + "/docker.sock"})
        totals.append((time.perf_counter() - t) * 1000 if r.returncode == 0 else float("nan"))
        time.sleep(0.3)
        for k, v in stages_after(mark).items(): stages.setdefault(k, []).append(v)
    print(f"{label:8} {cpus} CPU {mem} MB [{extra}]: cold total median {statistics.median(totals):.0f} ms {[int(x) for x in totals]}", flush=True)
    for k, v in stages.items():
        print(f"           {k:40} median {statistics.median(v):6.1f}  worst {max(v):6.1f}", flush=True)
sh(DZC, "engine", "stop"); sh("pkill", "-TERM", "-f", f"doze-containers[d] .*--run {RUN}( |$)")
print(sh("uptime").stdout.strip(), flush=True)
