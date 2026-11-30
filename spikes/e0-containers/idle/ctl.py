"""ctl.py: start and stop this investigation's own instances (source env.sh first).

  ctl.py doze-up [--nice N] [--taskpolicy ARGS] [-- daemon args...]   daemon + VM (woken), at nice N (default 0)
  ctl.py doze-down                                                    engine stop (VM off), daemon killed
  ctl.py kiri-up [--nice N] [--taskpolicy ARGS]                       `kiri daemon` headless, own HOME/data/socket
  ctl.py kiri-down
  ctl.py ps                                                           pid, nice, pri of every process of both

IDLE_DYLD=path/idleinject.dylib (with IDLE_PROC, IDLE_QOS, IDLE_TICK_*) injects inject/idleinject.c into the daemon,
and through its environment into the helper it spawns. Launched with start_new_session and an explicit nice, so no shell's BG_NICE applies.
"""
import json, os, shlex, signal, socket, subprocess, sys, time

E = os.environ
UID = os.getuid()


def ps_rows():
    out = subprocess.run(["ps", "-Ao", "pid=,ppid=,nice=,pri=,stat=,command="], capture_output=True, text=True).stdout
    rows = []
    for line in out.splitlines():
        p = line.split(None, 5)
        if len(p) == 6:
            rows.append({"pid": int(p[0]), "ppid": int(p[1]), "nice": p[2], "pri": p[3], "stat": p[4], "cmd": p[5]})
    return rows


def vz_pids(marker):
    """Virtualization XPC services whose open files mention marker (lsof: the disk or the kernel they hold)."""
    out = []
    for r in ps_rows():
        if "com.apple.Virtualization.VirtualMachine" in r["cmd"]:
            lsof = subprocess.run(["lsof", "-p", str(r["pid"])], capture_output=True, text=True).stdout
            if marker in lsof:
                out.append(r)
    return out


def mine():
    rows = []
    for r in ps_rows():
        if (E["DOZE_CONTAINERS_RUN"] in r["cmd"] and ("doze-containersd" in r["cmd"] or "doze-vmm" in r["cmd"])) or \
           (r["cmd"].startswith("/Applications/Kiri.app/") and "tsproxy" not in r["cmd"]) or "tsproxy.py" in r["cmd"]:
            rows.append(r)
    rows += vz_pids(E["WORK"])
    return rows


def launch(argv, nice, taskpolicy, env=None, log=None, cwd=None):
    pre = []
    if taskpolicy:
        pre = ["taskpolicy", *shlex.split(taskpolicy)]
    full = ["nice", "-n", str(nice), *pre, *argv] if nice else [*pre, *argv]
    lf = open(log, "a") if log else subprocess.DEVNULL
    env = dict(env or E)
    if env.get("IDLE_DYLD"):
        # SIP strips DYLD_* on the way through /usr/bin/python3, so the dylib travels as IDLE_DYLD and is set here
        env["DYLD_INSERT_LIBRARIES"] = env["IDLE_DYLD"]
    return subprocess.Popen(full, env=env, stdin=subprocess.DEVNULL, stdout=lf, stderr=lf, start_new_session=True, cwd=cwd)


def opts(args):
    nice, tp, rest = 0, None, []
    i = 0
    while i < len(args):
        if args[i] == "--nice":
            nice = int(args[i + 1]); i += 2
        elif args[i] == "--taskpolicy":
            tp = args[i + 1]; i += 2
        elif args[i] == "--":
            rest = args[i + 1:]; break
        else:
            raise SystemExit(f"? {args[i]}")
    return nice, tp, rest


def api(sock, method, path, timeout=30):
    s = socket.socket(socket.AF_UNIX); s.settimeout(timeout); s.connect(sock)
    s.sendall(f"{method} {path} HTTP/1.1\r\nHost: d\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".encode())
    data = b""
    while True:
        c = s.recv(65536)
        if not c:
            break
        data += c
    s.close()
    head, _, body = data.partition(b"\r\n\r\n")
    return (int(head.split()[1]) if head else 0), body


def doze_up(args):
    nice, tp, rest = opts(args)
    if os.getpriority(os.PRIO_PROCESS, 0) > nice:
        raise SystemExit(f"this process runs at nice {os.getpriority(os.PRIO_PROCESS, 0)}; cannot launch at {nice} without root")
    nice_rel = nice - os.getpriority(os.PRIO_PROCESS, 0)
    argv = [E["DZD"], "--data", E["DOZE_CONTAINERS_DATA"], "--run", E["DOZE_CONTAINERS_RUN"], "--assets",
            E["DOZE_CONTAINERS_ASSETS"], "--idle-exit-secs", "never", "--memory", "2048", "--cpus", "4", *rest]
    launch(argv, nice_rel, tp, log=os.path.join(E["WORK"], "doze", "daemon.log"))
    for _ in range(100):
        if os.path.exists(E["DOZE_CONTAINERS_RUN"] + "/docker.sock"):
            break
        time.sleep(0.1)
    time.sleep(0.3)
    r = subprocess.run([E["DZC"], "engine", "wake"], capture_output=True, text=True, timeout=180)
    print("wake:", r.returncode, r.stdout.strip()[:200], r.stderr.strip()[:200])


def doze_down(_):
    subprocess.run([E["DZC"], "engine", "stop"], capture_output=True, timeout=120)
    for r in mine():
        if "doze-containersd" in r["cmd"]:
            os.kill(r["pid"], signal.SIGTERM)
    for _ in range(100):
        if not [r for r in mine() if "doze-" in r["cmd"] or ("Virtualization" in r["cmd"])]:
            return
        time.sleep(0.2)
    print("still running:", [(r["pid"], r["cmd"][:80]) for r in mine()])


def kiri_env():
    b = E["KIRI_BASE"]
    e = dict(E)
    e.update({"HOME": os.path.join(b, "home"), "KIRI_DATA_DIR": os.path.join(b, "data"), "KIRI_SOCKET": E["KIRI_SOCK"],
              "KIRI_HTTP_PORT": "18391", "KIRI_HTTPS_PORT": "18753", "KIRI_CPUS": "4", "KIRI_MEMORY_MIB": "2048"})
    return e


def kiri_up(args):
    nice, tp, _ = opts(args)
    nice_rel = nice - os.getpriority(os.PRIO_PROCESS, 0)
    launch(["/Applications/Kiri.app/Contents/MacOS/kiri", "daemon"], nice_rel, tp, env=kiri_env(),
           log=os.path.join(E["KIRI_BASE"], "daemon.log"), cwd=E["KIRI_BASE"])
    for _ in range(300):
        try:
            if api(E["KIRI_SOCK"], "GET", "/_ping")[0] == 200:
                break
        except OSError:
            pass
        time.sleep(0.1)
    print("wake:", api(E["KIRI_SOCK"], "POST", "/kiri/wake", timeout=180))


def kiri_down(_):
    try:
        api(E["KIRI_SOCK"], "POST", "/kiri/sleep")
    except OSError:
        pass
    for r in mine():
        if r["cmd"].startswith("/Applications/Kiri.app/") and r["cmd"].endswith(" daemon"):
            os.kill(r["pid"], signal.SIGTERM)
    for _ in range(100):
        if not [r for r in mine() if "Kiri" in r["cmd"] or "Virtualization" in r["cmd"]]:
            return
        time.sleep(0.2)
    print("still running:", [(r["pid"], r["cmd"][:80]) for r in mine()])


def show(_):
    for r in mine():
        print(r["pid"], r["ppid"], "nice", r["nice"], "pri", r["pri"], r["stat"], r["cmd"][:110])


cmd = sys.argv[1]
{"doze-up": doze_up, "doze-down": doze_down, "kiri-up": kiri_up, "kiri-down": kiri_down, "ps": show}[cmd](sys.argv[2:])
