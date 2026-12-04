"""exec_stress.py [EXECS] [RUNS]: EXECS (default 2,000) short `docker exec` of mixed kinds against one container,
then RUNS (default 0) attached `docker run --rm` of mixed kinds, 8 at a time (`DOZE_STRESS_AT`, at most 8).
Exec kinds: no input; `sh -c` with a pipe (the `ip | sed` of the hang); `-i` with stdin piped; `-i` with stdin
closed at once; output larger than a pipe buffer; an exit code; one that ends before its stream can attach.
Run kinds: `docker run --rm alpine echo`; `-i` with input then stdin closed (`cat`); `-i` with stdin closed at once;
an exit code.

A command that takes over `DOZE_STRESS_HANG` s (default 10) is a hang: for the first 5 the daemon's stacks
(`sample <pid> 3`), its stream trace lines, its descriptors (`lsof`) and the container's processes are saved to
`DOZE_STRESS_OUT`/<n>/ (default out/exec-hangs), then the CLI is killed and the run goes on. Run with env.sh (or
your own instance's variables) sourced and DOCKER_HOST set; the daemon started with
DOZE_CONTAINERS_TRACE_STREAMS=1 for the trace. Ends with the counts and the latency of each part."""
import os, random, subprocess, sys, threading, time
from concurrent.futures import ThreadPoolExecutor

env = os.environ
EXECS = int(sys.argv[1]) if len(sys.argv) > 1 else 2000
RUNS = int(sys.argv[2]) if len(sys.argv) > 2 else 0
AT = min(8, int(env.get("DOZE_STRESS_AT", "8")))
HANG = float(env.get("DOZE_STRESS_HANG", "10"))
C = "doze-engine-stress"; IMG = env.get("DOZE_STRESS_IMAGE", "public.ecr.aws/docker/library/alpine:3.20")
here = os.path.dirname(os.path.abspath(__file__))
hangs_dir = env.get("DOZE_STRESS_OUT", os.path.join(here, "out", "exec-hangs"))
EXEC_KINDS = {
    "plain": (["docker", "exec", C, "true"], None, 0, None),
    "pipe": (["docker", "exec", C, "sh", "-c", "ip -4 addr show eth0 | sed -n 's/.*inet \\([0-9.]*\\).*/\\1/p'"], None, 0, None),
    "stdin": (["docker", "exec", "-i", C, "cat"], b"hi\n", 0, b"hi\n"),
    "stdin-closed": (["docker", "exec", "-i", C, "cat"], b"", 0, b""),
    "big": (["docker", "exec", C, "sh", "-c", "head -c 300000 /dev/zero | tr '\\0' x"], None, 0, 300000),
    "code": (["docker", "exec", C, "sh", "-c", "exit 3"], None, 3, None),
    "instant": (["docker", "exec", C, "echo", "fast"], None, 0, b"fast\n"),
}
RUN_KINDS = {
    "run-echo": (["docker", "run", "--rm", IMG, "echo", "hi"], None, 0, b"hi\n"),
    "run-i": (["docker", "run", "--rm", "-i", IMG, "cat"], b"in\n", 0, b"in\n"),
    "run-i-closed": (["docker", "run", "--rm", "-i", IMG, "cat"], b"", 0, b""),
    "run-code": (["docker", "run", "--rm", IMG, "sh", "-c", "echo x; exit 4"], None, 4, b"x\n"),
}
sh = lambda *a: subprocess.run(list(a), capture_output=True, text=True)
LINUX = sys.platform.startswith("linux")
daemon = (sh("pgrep", "-f", "doze-containers[d]( |$)") if LINUX else
          sh("pgrep", "-f", "doze-containers[d] .*--run " + env["DOZE_CONTAINERS_RUN"] + "( |$)")).stdout.split()[0]
lock = threading.Lock()
counts = {k: [0, 0, 0] for k in list(EXEC_KINDS) + list(RUN_KINDS)}
hangs = []; times = {"exec": [], "run": []}


def evidence(n, kind, argv, started):
    d = os.path.join(hangs_dir, str(n)); os.makedirs(d, exist_ok=True)
    if LINUX:
        # Each thread's kernel stack and state (`sample` is macOS's), and the descriptors.
        stacks = []
        for t in os.listdir(f"/proc/{daemon}/task"):
            stacks.append(f"-- {t} {open(f'/proc/{daemon}/task/{t}/comm').read().strip()}\n" + open(f"/proc/{daemon}/task/{t}/stack").read() if os.path.exists(f"/proc/{daemon}/task/{t}/stack") else t)
        open(os.path.join(d, "sample.txt"), "w").write("\n".join(stacks))
        open(os.path.join(d, "lsof.txt"), "w").write("\n".join(f"{fd} {os.readlink(f'/proc/{daemon}/fd/{fd}')}" for fd in os.listdir(f"/proc/{daemon}/fd")))
        log_path = os.environ.get("DOZE_CONTAINERS_LOG", os.environ["DOZE_CONTAINERS_RUN"] + "/daemon.log")
        log = (open(log_path, errors="replace").read() if os.path.exists(log_path) else sh("journalctl", "-u", "doze-containers", "-n", "2000", "--no-pager").stdout).splitlines()
    else:
        subprocess.run(["sample", daemon, "3", "-file", os.path.join(d, "sample.txt")], capture_output=True)
        open(os.path.join(d, "lsof.txt"), "w").write(sh("lsof", "-p", daemon).stdout)
        log = open(os.environ.get("DOZE_CONTAINERS_LOG", os.environ["DOZE_CONTAINERS_RUN"] + "/daemon.log"), errors="replace").read().splitlines()
    open(os.path.join(d, "trace.txt"), "w").write("\n".join(l for l in log[-600:] if l.startswith("stream ")))
    open(os.path.join(d, "top.txt"), "w").write(sh("docker", "top", C).stdout + sh("docker", "ps", "-a").stdout)
    open(os.path.join(d, "what.txt"), "w").write(f"{kind} {argv} started {started} at {time.strftime('%H:%M:%S')}\n")


def one(n, kinds, part):
    kind = random.choice(list(kinds)); argv, stdin, code, want = kinds[kind]
    t = time.time()
    p = subprocess.Popen(argv, stdin=subprocess.PIPE if stdin is not None else subprocess.DEVNULL,
                         stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    try:
        out, err = p.communicate(stdin, timeout=HANG)
        took = time.time() - t
        ok = p.returncode == code and (want is None or (len(out) == want if isinstance(want, int) else out == want))
        with lock:
            counts[kind][0] += 1; counts[kind][1] += 0 if ok else 1; times[part].append(took)
            if not ok: print(f"{n} {kind}: rc {p.returncode} out {len(out)} B err {err[-160:]!r}", flush=True)
    except subprocess.TimeoutExpired:
        with lock:
            counts[kind][2] += 1; hangs.append((n, kind)); first = len(hangs) <= 5
        print(f"{n} {kind}: HANG at {time.strftime('%H:%M:%S')}" + (f"; evidence in {hangs_dir}/{n}" if first else ""), flush=True)
        if first: evidence(n, kind, argv, t)
        p.kill(); p.communicate()


def summary(part, n, elapsed):
    s = sorted(times[part])
    if s:
        print(f"{part}: {n} in {elapsed:.0f} s, {AT} at a time: median {s[len(s)//2]*1000:.1f} ms, "
              f"99th {s[int(len(s)*0.99)]*1000:.1f} ms, worst {s[-1]*1000:.0f} ms", flush=True)


print(sh("uptime").stdout.strip(), flush=True)
sh("docker", "rm", "-f", C)
if EXECS:
    sh("docker", "run", "-d", "--name", C, IMG, "sleep", "36000")
    t0 = time.time()
    with ThreadPoolExecutor(AT) as ex: list(ex.map(lambda n: one(n, EXEC_KINDS, "exec"), range(EXECS)))
    summary("exec", EXECS, time.time() - t0)
    sh("docker", "rm", "-f", C)
if RUNS:
    t0 = time.time()
    with ThreadPoolExecutor(AT) as ex: list(ex.map(lambda n: one(EXECS + n, RUN_KINDS, "run"), range(RUNS)))
    summary("run", RUNS, time.time() - t0)
print(f"hangs {len(hangs)} (over {HANG:.0f} s)")
for k, (n, bad, hung) in counts.items():
    if n or hung: print(f"  {k:13} {n:5} done, {bad} wrong, {hung} hung")
print(sh("uptime").stdout.strip(), flush=True)
