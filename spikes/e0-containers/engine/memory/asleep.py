"""asleep.py N [PORT]: h2h section 4's "first byte, container asleep" N times on our instance: an nginx with
dev.doze.sleep=3 published on PORT; each round waits 10 s (frozen after 3 s, stopped 3 s later), then one
`GET /` timed from connect to the first byte, with a 20 s timeout. A failure prints the daemon's and the guest's
last log lines. Run with env.sh sourced."""
import os, socket, subprocess, sys, time
N = int(sys.argv[1]); PORT = int(sys.argv[2]) if len(sys.argv) > 2 else 18081
RUN = os.environ["DOZE_CONTAINERS_RUN"]
sh = lambda *a: subprocess.run(list(a), capture_output=True, text=True)
IMG = "public.ecr.aws/docker/library/nginx:alpine"
def first_byte(timeout=20):
    t = time.perf_counter()
    s = socket.create_connection(("127.0.0.1", PORT), timeout=timeout)
    s.sendall(b"GET / HTTP/1.0\r\nHost: x\r\n\r\n")
    b = s.recv(1)
    ms = (time.perf_counter() - t) * 1000
    while s.recv(65536):
        pass
    s.close()
    if b != b"H":
        raise RuntimeError(f"no HTTP answer: {b!r}")
    return ms
sh("docker", "rm", "-f", "dzm-sleep")
r = sh("docker", "run", "-d", "--name", "dzm-sleep", "--label", "dev.doze.sleep=3", "-p", f"{PORT}:80", IMG)
print("run:", r.returncode, r.stderr.strip()[-200:], flush=True)
for _ in range(60):
    try:
        first_byte(3); break
    except Exception:
        time.sleep(1)
ok, bad = [], 0
for i in range(N):
    while os.getloadavg()[0] >= 4:
        time.sleep(5)
    time.sleep(10)
    mark = os.path.getsize(RUN + "/daemon.log"); cmark = os.path.getsize(RUN + "/console.log")
    t0 = time.strftime("%H:%M:%S") + f" up={time.clock_gettime_ns(time.CLOCK_UPTIME_RAW)}"
    import threading
    def watchdog(i=i):
        time.sleep(5)
        if not done.is_set():
            d = sh("pgrep", "-f", "doze-containersd --data " + os.environ["DOZE_CONTAINERS_DATA"]).stdout.split()
            if d:
                out = sh("sample", d[0], "2", "-mayDie").stdout
                open(f"sample-hang-{i}.txt", "w").write(out)
            print(f"  hang at round {i}: sampled the daemon", flush=True)
            if os.environ.get("NUDGE"):
                t = time.perf_counter(); r = sh("docker", "run", "--rm", "public.ecr.aws/docker/library/alpine:3.20", "true")
                print(f"  nudged (docker run --rm alpine true, rc {r.returncode}, {1000*(time.perf_counter()-t):.0f} ms) at {time.strftime('%H:%M:%S')}", flush=True)
                return
            print("  logs:", sh("docker", "logs", "-t", "--tail", "6", "dzm-sleep").stdout[-1200:], sh("docker", "logs", "-t", "--tail", "6", "dzm-sleep").stderr[-1200:], flush=True)
            print("  guest sockets:", sh("docker", "run", "--rm", "--net=host", "public.ecr.aws/docker/library/alpine:3.20", "sh", "-c", "cat /proc/net/tcp | awk 'NR>1 && ($2 ~ /:0050$/ || $3 ~ /:0050$/)'").stdout[-2000:], flush=True)
            hp = sh("pgrep", "-f", "doze-vmm --run " + RUN).stdout.split()
            if hp:
                open(f"sample-helper-{i}.txt", "w").write(sh("sample", hp[0], "2", "-mayDie").stdout)
                print("  unix queues:", "\n".join(l for l in sh("netstat", "-f", "unix", "-an").stdout.splitlines() if "dzm-501" in l or " 0 " not in l[:40])[-3000:], flush=True)
                print("  helper fds:", sh("lsof", "-p", hp[0]).stdout.count("unix"), "unix,", sh("lsof", "-p", hp[0]).stdout.count("vsock"), "vsock", flush=True)
            print("  inspect:", sh(os.environ["DZC"], "inspect", "dzm-sleep").stdout[:600], flush=True)
    done = threading.Event(); threading.Thread(target=watchdog, daemon=True).start()
    try:
        ms = first_byte(); done.set(); ok.append(ms)
        if ms > 1000:
            print(f"  late answer: {ms:.0f} ms at {time.strftime('%H:%M:%S')}", flush=True); print(f"{i:2} {t0} {ms:7.1f} ms", flush=True)
    except Exception as e:
        done.set(); bad += 1; print(f"{i:2} {t0} FAILED: {e!r}", flush=True)
        print("  daemon:", open(RUN + "/daemon.log", errors="replace").read()[mark:][-1500:], flush=True)
        if os.environ.get("STOP_ON_FAIL"):
            print("stopping at the first failure", flush=True); break
        print("  guest:", open(RUN + "/console.log", errors="replace").read()[cmark:][-1500:], flush=True)
ok.sort()
print(f"{len(ok)} ok, {bad} failed; median {ok[len(ok)//2] if ok else 0:.1f} ms, worst {max(ok) if ok else 0:.1f} ms", flush=True)
sh("docker", "rm", "-f", "dzm-sleep")
