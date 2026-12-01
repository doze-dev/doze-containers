"""The Linux host's side of the harness: what macOS gets from `ps`, `footprint`, `vm_stat` and `sysctl`, read from
/proc and /sys/fs/cgroup instead. Standard library only; imports nothing of the harness (common.py imports it).

- processes: /proc/<pid>/stat (ppid, nice, utime+stime in clock ticks), cmdline, comm and the exe link's name;
- memory of a process: PSS (/proc/<pid>/smaps_rollup `Pss:`), so pages shared between a product's processes count
  once in all;
- memory of a container: its cgroup's memory.current (cgroup v2);
- the host: /proc/meminfo and the load average.
"""
import os, re, subprocess, time

CLK = os.sysconf("SC_CLK_TCK")
CG = "/sys/fs/cgroup"


def _read(path, binary=False):
    try:
        with open(path, "rb" if binary else "r") as f:
            return f.read()
    except (OSError, ValueError):
        return None


def proc_table():
    """pid -> dict(ppid, nice, cpu seconds, cmd, comm, exe): the same keys as common.ps_table on macOS, plus comm and
    exe (the executable's file name, from /proc/<pid>/exe; empty for kernel threads)."""
    t = {}
    for d in os.listdir("/proc"):
        if not d.isdigit():
            continue
        pid = int(d)
        st = _read(f"/proc/{pid}/stat")
        if not st:
            continue
        i = st.rfind(")")
        comm = st[st.find("(") + 1:i]
        f = st[i + 2:].split()
        if len(f) < 17:
            continue
        raw = _read(f"/proc/{pid}/cmdline", binary=True) or b""
        cmd = raw.rstrip(b"\0").replace(b"\0", b" ").decode(errors="replace").strip() or f"[{comm}]"
        try:
            exe = os.path.basename(os.readlink(f"/proc/{pid}/exe"))
            if exe.endswith(" (deleted)"):
                exe = exe[: -len(" (deleted)")]
        except OSError:
            exe = ""
        try:
            t[pid] = {"ppid": int(f[1]), "nice": f[16], "cpu": (int(f[11]) + int(f[12])) / CLK, "cmd": cmd,
                      "comm": comm, "exe": exe}
        except ValueError:
            pass
    return t


def name(r):
    """A process's program name: the exe link's file name, else argv[0]'s, else comm."""
    if r.get("exe"):
        return r["exe"]
    first = r["cmd"].split(None, 1)[0] if r["cmd"] and not r["cmd"].startswith("[") else ""
    return os.path.basename(first) or r.get("comm", "")


def pss_mb(pid):
    s = _read(f"/proc/{pid}/smaps_rollup")
    if not s:
        return None
    m = re.search(r"^Pss:\s+(\d+) kB", s, re.M)
    return int(m.group(1)) / 1024 if m else None


def cgroup_of(pid):
    """The process's cgroup v2 path, relative to /sys/fs/cgroup (e.g. /system.slice/docker.service)."""
    s = _read(f"/proc/{pid}/cgroup") or ""
    for line in s.splitlines():
        if line.startswith("0::"):
            return line[3:].strip()
    return None


def under(path, prefixes):
    """Whether a relative cgroup path is one of prefixes or below it (a prefix ending in '/' or '-' is a stem)."""
    if not path:
        return False
    for p in prefixes:
        if p.endswith(("/", "-")):
            if path.startswith(p):
                return True
        elif path == p or path.startswith(p + "/"):
            return True
    return False


def memory_current_mb(cgdir):
    s = _read(os.path.join(cgdir, "memory.current"))
    try:
        return int(s) / 1048576
    except (TypeError, ValueError):
        return None


def cgroup_dirs(parent):
    """Child cgroups of parent (directories holding cgroup.procs)."""
    try:
        return sorted(os.path.join(parent, d) for d in os.listdir(parent)
                      if os.path.exists(os.path.join(parent, d, "cgroup.procs")))
    except OSError:
        return []


def meminfo():
    out = {}
    for line in (_read("/proc/meminfo") or "").splitlines():
        k, _, v = line.partition(":")
        try:
            out[k.strip()] = int(v.split()[0])
        except (IndexError, ValueError):
            pass
    return out


def host_state():
    """The host's load and memory now (the Linux counterpart of common.mac_state): MemFree, MemAvailable, Cached and
    swap in use (SwapTotal - SwapFree), in MB. compressor_mb stays for the report's sake (no compressor: zswap is not
    read)."""
    m = meminfo()
    mb = lambda k: round(m.get(k, 0) / 1024)
    return {"load1": round(os.getloadavg()[0], 2), "free_mb": mb("MemFree"), "available_mb": mb("MemAvailable"),
            "cached_mb": mb("Cached"), "compressor_mb": 0,
            "swap_used_mb": round((m.get("SwapTotal", 0) - m.get("SwapFree", 0)) / 1024), "at": time.strftime("%H:%M:%S")}


def _out(cmd):
    try:
        return subprocess.run(cmd, capture_output=True, text=True, timeout=30).stdout.strip()
    except (OSError, subprocess.SubprocessError):
        return ""


def machine():
    cpu = _read("/proc/cpuinfo") or ""
    m = re.search(r"^model name\s*:\s*(.+)$", cpu, re.M)
    chip = m.group(1).strip() if m else ""
    if not chip:
        m = re.search(r"^Model name:\s*(.+)$", _out(["lscpu"]), re.M)
        chip = m.group(1).strip() if m else "?"
    osr = {}
    for line in (_read("/etc/os-release") or "").splitlines():
        k, _, v = line.partition("=")
        osr[k] = v.strip().strip('"')
    return {"platform": "linux", "chip": chip, "cores": str(os.cpu_count()),
            "memory bytes": str(meminfo().get("MemTotal", 0) * 1024), "OS": osr.get("PRETTY_NAME", "?"),
            "kernel": _out(["uname", "-r"]), "arch": _out(["uname", "-m"]), "virtualization": _out(["systemd-detect-virt"]),
            "docker CLI": _out(["docker", "--version"]), "compose": _out(["docker", "compose", "version", "--short"])}
