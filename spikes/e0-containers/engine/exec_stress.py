"""exec_stress.py [N]: N (default 2,000) short `docker exec` of mixed kinds, 8 at a time, against one container.
Kinds: no input; `sh -c` with a pipe (the `ip | sed` of the hang); `-i` with stdin piped; `-i` with stdin closed at
once; output larger than a pipe buffer; an exit code; one that ends before its stream can attach. An exec that takes
over 10 s is a hang: the daemon's stacks (`sample <pid> 3`), its stream trace lines, its descriptors (`lsof`) and the
container's processes are saved to out/exec-hangs/<n>/, then the CLI is killed and the run goes on. Run with env.sh
sourced and the daemon started with DOZE_CONTAINERS_TRACE_STREAMS=1."""
import os, random, subprocess, sys, threading, time
from concurrent.futures import ThreadPoolExecutor

env = os.environ; N = int(sys.argv[1]) if len(sys.argv) > 1 else 2000
C = "doze-engine-stress"; IMG = "public.ecr.aws/docker/library/alpine:3.20"
here = os.path.dirname(os.path.abspath(__file__)); hangs_dir = os.path.join(here, "out", "exec-hangs")
KINDS = {
    "plain": (["docker", "exec", C, "true"], None, 0),
    "pipe": (["docker", "exec", C, "sh", "-c", "ip -4 addr show eth0 | sed -n 's/.*inet \\([0-9.]*\\).*/\\1/p'"], None, 0),
    "stdin": (["docker", "exec", "-i", C, "cat"], b"hi\n", 0),
    "stdin-closed": (["docker", "exec", "-i", C, "cat"], b"", 0),
    "big": (["docker", "exec", C, "sh", "-c", "head -c 300000 /dev/zero | tr '\\0' x"], None, 0),
    "code": (["docker", "exec", C, "sh", "-c", "exit 3"], None, 3),
    "instant": (["docker", "exec", C, "echo", "fast"], None, 0),
}
sh = lambda *a: subprocess.run(list(a), capture_output=True, text=True)
daemon = sh("pgrep", "-f", "doze-containers[d] .*--run " + env["DOZE_CONTAINERS_RUN"] + "( |$)").stdout.split()[0]
lock = threading.Lock(); counts = {k: [0, 0, 0] for k in KINDS}; hangs = []; slow = []


def evidence(n, kind, argv, started):
    d = os.path.join(hangs_dir, str(n)); os.makedirs(d, exist_ok=True)
    subprocess.run(["sample", daemon, "3", "-file", os.path.join(d, "sample.txt")], capture_output=True)
    open(os.path.join(d, "lsof.txt"), "w").write(sh("lsof", "-p", daemon).stdout)
    log = open(env["DOZE_CONTAINERS_RUN"] + "/daemon.log", errors="replace").read().splitlines()
    open(os.path.join(d, "trace.txt"), "w").write("\n".join(l for l in log[-400:] if l.startswith("stream ")))
    open(os.path.join(d, "top.txt"), "w").write(sh("docker", "top", C).stdout)
    open(os.path.join(d, "what.txt"), "w").write(f"{kind} {argv} started {started}\n")


def one(n):
    kind = random.choice(list(KINDS)); argv, stdin, code = KINDS[kind]
    t = time.time()
    p = subprocess.Popen(argv, stdin=subprocess.PIPE if stdin is not None else subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    try:
        out, err = p.communicate(stdin, timeout=10)
        ok = p.returncode == code and (kind != "big" or len(out) == 300000) and (kind != "stdin" or out == b"hi\n")
        with lock:
            counts[kind][0] += 1; counts[kind][1] += 0 if ok else 1; slow.append(time.time() - t)
            if not ok: print(f"{n} {kind}: rc {p.returncode} out {len(out)} B err {err[-120:]!r}", flush=True)
    except subprocess.TimeoutExpired:
        with lock: counts[kind][2] += 1; hangs.append((n, kind))
        print(f"{n} {kind}: HANG at {time.strftime('%H:%M:%S')}; evidence in out/exec-hangs/{n}", flush=True)
        evidence(n, kind, argv, t); p.kill(); p.communicate()


print(sh("uptime").stdout.strip(), flush=True)
sh("docker", "rm", "-f", C); sh("docker", "run", "-d", "--name", C, IMG, "sleep", "36000")
t0 = time.time()
with ThreadPoolExecutor(8) as ex: list(ex.map(one, range(N)))
slow.sort()
print(f"{N} execs in {time.time() - t0:.0f} s, 8 at a time: hangs {len(hangs)}, median {slow[len(slow)//2]*1000:.0f} ms, 99th {slow[int(len(slow)*0.99)]*1000:.0f} ms")
for k, (n, bad, hung) in counts.items(): print(f"  {k:13} {n:5} done, {bad} wrong, {hung} hung")
sh("docker", "rm", "-f", C)
print(sh("uptime").stdout.strip(), flush=True)
