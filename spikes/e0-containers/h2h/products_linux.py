"""The three products on a Linux host, one at a time on the same machine, each started and stopped by the harness
(which runs as root): Doze (installed by ../linux/install.sh, under systemd), the distribution's Docker (dockerd) and
Kiri's Linux engine.

What macOS calls the VM maps to the engine's agent: Doze's `doze-guest`, Kiri's `kiri-init`; dockerd has none and
never sleeps. A product's memory is the PSS of its own processes plus the memory.current of its containers' cgroups
(memory_of); its processes are found in /proc by program name, leaving out any that runs inside one of its containers.
"""
import glob, hashlib, json, os, shlex, shutil, signal, subprocess, time
from common import *
import linuxhost as lh
from products import Product, _api_unix


def systemctl(*a, timeout=180):
    return run(["systemctl", *a], timeout=timeout, nice=0)   # starting and stopping a product: nice 0


def unit_active(unit):
    return subprocess.run(["systemctl", "is-active", "--quiet", unit]).returncode == 0


def _sha16(path):
    try:
        return hashlib.sha256(open(path, "rb").read()).hexdigest()[:16]
    except OSError:
        return None


def _first_line(cmd):
    try:
        return (subprocess.run(cmd, capture_output=True, text=True, timeout=30).stdout.strip().splitlines() or [""])[0]
    except (OSError, subprocess.SubprocessError):
        return ""


class LinuxProduct(Product):
    EXES = {}            # program name -> role
    AGENT = ()           # roles whose presence means "awake" (the VM's counterpart)
    has_agent = True
    cold_service_note = ""

    def container_cgroups(self, fresh=True):
        """Absolute cgroup directories of the product's containers now."""
        return []

    def container_prefixes(self):
        """Relative cgroup paths (or stems) under which a process belongs to a container, not to the engine."""
        return [c[len(lh.CG):] for c in self.container_cgroups(fresh=False)]

    def _procs(self):
        t = ps_table(); pre = self.container_prefixes(); out = {}
        for pid, r in t.items():
            role = self.EXES.get(lh.name(r))
            if not role:
                continue
            if pre and lh.under(lh.cgroup_of(pid), pre):
                continue   # a process of a container (an init the engine runs inside it): counted in the cgroup
            out[pid] = role
        return out

    def agent_pids(self):
        return [pid for pid, role in self.procs().items() if role in self.AGENT]

    def vm_state(self):
        return "awake" if self.agent_pids() else "asleep"

    def active(self):
        return bool(self.procs())

    def wait_gone(self, secs, names=None):
        end = time.time() + secs
        while time.time() < end:
            left = self.procs()
            if names:
                left = {p: r for p, r in left.items() if r in names}
            if not left:
                return {}
            time.sleep(0.2)
        return self.procs()

    def kill_left(self, secs=30):
        """After a stop: whatever of ours is left after secs is sent SIGTERM, then SIGKILL (logged)."""
        left = self.wait_gone(secs)
        for sig in (signal.SIGTERM, signal.SIGKILL):
            if not left:
                return
            log(f"  {self.name}: still running after stop, sending {sig.name}: {left}")
            for pid in left:
                try:
                    os.kill(pid, sig)
                except ProcessLookupError:
                    pass
            left = self.wait_gone(10)

    # the "service stopped" cold row (Linux only): stop everything, then time what a user's first command meets
    def cold_service_stop(self):
        self.stop()

    def cold_service_start(self):
        """Timed, before the run: what a user must start first. (True, "") when the run starts it by itself."""
        return True, ""


def memory_of(p):
    """The product's memory: (a) PSS of its own processes, (b) memory.current of its containers' cgroups; total (a)+(b)
    with the split in `split` for the row's note. The same keys as common.footprint_of, plus engine_mb, containers_mb,
    cgroups and split."""
    cgs = p.container_cgroups(fresh=True)
    f = footprint_of(p.procs())
    cmb = [x for x in (lh.memory_current_mb(c) for c in cgs) if x is not None]
    containers = round(sum(cmb), 1)
    roles = {}
    for x in f["procs"]:
        roles[x["role"]] = roles.get(x["role"], 0) + x["mb"]
    split = (f"engine processes {f['total_mb']} MB (" + (", ".join(f"{k} {round(v, 1)}" for k, v in roles.items()) or "no process")
             + f"), containers {containers} MB ({len(cmb)} cgroups)")
    return dict(f, total_mb=round(f["total_mb"] + containers, 1), engine_mb=f["total_mb"], containers_mb=containers,
                cgroups=len(cmb), split=split)


# ---------------------------------------------------------------------------------------------- Doze
class LinuxDoze(LinuxProduct):
    """../linux/install.sh's engine under systemd: doze-containers.socket (/run/doze-containers/docker.sock, socket
    activation, the daemon gets it on stdin) and doze-containers.service. For the run the service gets a drop-in that
    keeps the daemon from exiting idle; it is removed at stop."""
    name = "doze"
    sleep_label = True
    LIB = "/usr/local/lib/doze-containers"
    RUN = "/run/doze-containers"
    DATA = "/var/lib/doze-containers"
    CGROUP = "/sys/fs/cgroup/doze-containers"
    DROPIN = "/run/systemd/system/doze-containers.service.d/h2h.conf"
    EXES = {"doze-containersd": "daemon", "doze-guest": "agent"}
    AGENT = ("agent",)
    cold_service_note = ("`dzc-test engine stop`, then `systemctl stop doze-containers.service` (the socket left listening): "
                         "the run's first connection starts the daemon (socket activation), which starts the agent")

    def __init__(self):
        self.dzc = "/usr/local/lib/doze-containers/dzc-test"
        self.data = self.DATA

    def docker_host(self):
        return f"unix://{self.RUN}/docker.sock"

    def env(self):
        e = super().env()
        e["DOZE_CONTAINERS_RUN"] = self.RUN
        return e

    def prepare(self, refresh_assets=False):
        if refresh_assets:
            log("  --refresh-assets does nothing on Linux: ../linux/install.sh installs the engine")
        for f in (os.path.join(self.LIB, "doze-containersd"), os.path.join(self.LIB, "doze-guest"), self.dzc):
            if not os.path.exists(f):
                raise SystemExit(f"{f} missing: install the engine with spikes/e0-containers/linux/install.sh")

    def socket_active(self):
        return unit_active("doze-containers.socket")

    def dzc_(self, *a, timeout=120):
        # dzc-test starts a daemon of its own when nothing answers: never run it unless systemd's socket is listening
        if not self.socket_active():
            return 1, "", "doze-containers.socket is not active: dzc-test not run", 0.0
        return run([self.dzc, *a], env=self.env(), timeout=timeout, nice=0)

    def install_dropin(self):
        os.makedirs(os.path.dirname(self.DROPIN), exist_ok=True)
        open(self.DROPIN, "w").write("[Service]\nExecStart=\nExecStart=" + os.path.join(self.LIB, "doze-containersd")
                                     + " --inherit --idle-exit-secs never\n")
        systemctl("daemon-reload")

    def remove_dropin(self):
        if os.path.exists(self.DROPIN):
            os.remove(self.DROPIN)
            try:
                os.rmdir(os.path.dirname(self.DROPIN))
            except OSError:
                pass
            systemctl("daemon-reload")

    def daemon_cmds(self):
        procs, t = self.procs(), ps_table()
        return [t[pid]["cmd"] for pid, role in procs.items() if role == "daemon" and pid in t]

    def start(self):
        vm_event(self.name, "engine+VM start")
        self.prepare()
        self.install_dropin()
        if unit_active("doze-containers.service") and not all("--idle-exit-secs never" in c for c in self.daemon_cmds()):
            systemctl("stop", "doze-containers.service")   # a daemon started without the drop-in: the next one has it
            self.wait_gone(30, names=("daemon",))
        systemctl("start", "doze-containers.socket")
        ok = self.wait_ready()
        self.dzc_("engine", "wake", timeout=180)
        return ok and self.wait_ready()

    def vm_stop(self):
        vm_event(self.name, "VM stop")
        self.dzc_("engine", "stop", timeout=120)
        for _ in range(100):
            if not self.agent_pids():
                return
            time.sleep(0.2)

    def vm_wake(self):
        if self.vm_state() == "awake":
            return
        vm_event(self.name, "VM wake")
        self.dzc_("engine", "wake", timeout=180)

    def stop(self):
        vm_event(self.name, "engine+VM stop")
        if self.socket_active():
            self.dzc_("engine", "stop", timeout=120)   # containers and the agent (KillMode=process keeps it otherwise)
        systemctl("stop", "doze-containers.service", "doze-containers.socket")
        self.remove_dropin()
        self.kill_left(30)

    def active(self):
        return bool(self.procs()) or self.socket_active() or unit_active("doze-containers.service")

    def cold_service_stop(self):
        vm_event(self.name, "engine+VM stop", detail="cold-start row: service stopped, socket listening")
        if not self.socket_active():
            self.install_dropin(); systemctl("start", "doze-containers.socket")
        self.dzc_("engine", "stop", timeout=120)
        systemctl("stop", "doze-containers.service")
        self.kill_left(30)

    def container_cgroups(self, fresh=True):
        return lh.cgroup_dirs(self.CGROUP)

    def container_prefixes(self):
        return [self.CGROUP[len(lh.CG):] + "/"]

    def data_paths(self):
        return [self.DATA]

    def install_paths(self):
        return [self.LIB]

    def version(self):
        bins = {f: _sha16(os.path.join(self.LIB, f)) for f in ("doze-containersd", "doze-guest", "dzc-test")}
        dated = {f: time.strftime("%Y-%m-%d %H:%M", time.localtime(os.path.getmtime(os.path.join(self.LIB, f))))
                 for f in bins if os.path.exists(os.path.join(self.LIB, f))}
        rev = subprocess.run(["git", "-C", REPO, "rev-parse", "--short", "HEAD"], capture_output=True, text=True).stdout.strip()
        return {"binaries sha256/16": bins, "installed": dated, "repository HEAD (read-only mount)": rev or "?",
                "run as": "systemd socket activation; drop-in `--inherit --idle-exit-secs never` for the run",
                "source": "spikes/e0-containers/linux/install.sh"}


# ---------------------------------------------------------------------------------------------- dockerd
class LinuxDockerd(LinuxProduct):
    """The distribution's Docker (docker.io), systemd cgroup driver. It never sleeps: vm_stop and vm_wake do nothing,
    and its cold start is from stopped services with docker.socket listening (the first connection starts dockerd)."""
    name = "dockerd"
    has_agent = False
    EXES = {"dockerd": "dockerd", "containerd": "containerd", "containerd-shim-runc-v2": "shim",
            "docker-proxy": "docker-proxy", "runc": "runc"}
    UNITS_STOP = ("docker.service", "docker.socket", "containerd.service")
    cold_service_note = ("`systemctl stop docker.service docker.socket containerd.service`, then `systemctl start docker.socket`: "
                         "the run's first connection starts dockerd (socket activation), which starts containerd")

    def docker_host(self):
        return "unix:///var/run/docker.sock"

    def start(self):
        vm_event(self.name, "engine start")
        rc, o, e, _ = systemctl("start", "docker.socket", "docker.service")
        if rc != 0:
            raise RuntimeError("systemctl start docker: " + (e or o)[-300:])
        return self.wait_ready()

    def stop(self):
        vm_event(self.name, "engine stop")
        systemctl("stop", *self.UNITS_STOP)
        self.kill_left(60)

    def vm_stop(self):
        pass   # never sleeps

    def vm_wake(self):
        if not self.ready():
            self.start()

    def vm_state(self):
        return "awake (never sleeps)" if any(r == "dockerd" for r in self.procs().values()) else "stopped"

    def active(self):
        return bool(self.procs()) or any(unit_active(u) for u in self.UNITS_STOP)

    def cold_service_stop(self):
        self.stop()
        vm_event(self.name, "engine start", detail="cold-start row: docker.socket listening, services stopped")
        systemctl("start", "docker.socket")

    def container_cgroups(self, fresh=True):
        return sorted(glob.glob(os.path.join(lh.CG, "system.slice", "docker-*.scope")) +
                      lh.cgroup_dirs(os.path.join(lh.CG, "docker")))   # the latter with the cgroupfs driver

    def container_prefixes(self):
        return ["/system.slice/docker-", "/docker/"]

    def data_paths(self):
        return ["/var/lib/docker", "/var/lib/containerd"]

    def install_paths(self):
        path = os.environ.get("PATH", "") + ":/usr/sbin:/usr/bin:/usr/libexec/docker:/usr/lib/docker"
        out = []
        for b in self.EXES:
            w = shutil.which(b, path=path)
            if w and os.path.realpath(w) not in out:
                out.append(os.path.realpath(w))
        return out

    def version(self):
        sv = run(["docker", "version", "--format", "{{.Server.Version}}"], env=self.env(), timeout=30)[1].strip()
        try:
            pkgs = subprocess.run(["dpkg-query", "-W", "-f", "${Package} ${Version}\\n", "docker.io", "containerd", "runc"],
                                  capture_output=True, text=True, timeout=30).stdout.strip().replace("\n", ", ")
        except (OSError, subprocess.SubprocessError):
            pkgs = ""
        return {"docker engine": sv or "?", "packages": pkgs or "?", "containerd": _first_line(["containerd", "--version"]),
                "runc": _first_line(["runc", "--version"]), "cgroup driver": run(["docker", "info", "--format", "{{.CgroupDriver}}"], env=self.env(), timeout=30)[1].strip(),
                "source": "the distribution's docker.io package", "run as": "systemd: docker.socket, docker.service, containerd.service"}


# ---------------------------------------------------------------------------------------------- Kiri
class LinuxKiri(LinuxProduct):
    """Kiri 0.2.2's Linux engine: `$H2H_KIRI_DIR/kiri daemon` (default /opt/kiri-h2h) run as root in the background,
    with the K=V pairs of $H2H_KIRI_ENV, its socket at $H2H_KIRI_SOCKET (default /run/kiri-h2h/kiri.sock). Its
    processes are `kiri` and `kiri-init`; it is "awake" while kiri-init runs.

    KIRI-LINUX: start_daemon, stop, vm_stop, vm_wake and container_cgroups are the parts to finish once it is known how
    Kiri runs on Linux (whether it has the macOS build's /kiri/sleep and /kiri/wake, whether it idles, where its
    containers' cgroups are: set $H2H_KIRI_CGROUP_GLOB if `docker inspect`'s pid does not lead to them)."""
    name = "kiri"
    EXES = {"kiri": "daemon", "kiri-init": "agent"}
    AGENT = ("agent",)
    cold_service_note = "the daemon stopped; timed from `kiri daemon` (nice 0) to its socket answering, then the run"

    def __init__(self):
        self.dir = os.environ.get("H2H_KIRI_DIR", "/opt/kiri-h2h")
        self.sock = os.environ.get("H2H_KIRI_SOCKET", "/run/kiri-h2h/kiri.sock")
        self.extra = dict(kv.split("=", 1) for kv in shlex.split(os.environ.get("H2H_KIRI_ENV", "")) if "=" in kv)
        self.data = self.extra.get("KIRI_DATA_DIR", "/var/lib/kiri-h2h")
        self.proc = None
        self._cg = []

    def docker_host(self):
        return f"unix://{self.sock}"

    def agent_pids(self):
        """Every kiri-init, wherever it runs (it may be its containers' init: then it is not among procs(), whose
        exclusion needs the containers' cgroups, which need this)."""
        return [pid for pid, r in ps_table().items() if lh.name(r) == "kiri-init" and pid != os.getpid()]

    def daemon_env(self):
        # Kiri 0.2.2 on Linux (read from its source): `kiri daemon` as root, kiri-init beside it, HOME for its own
        # state ($HOME/.kiri), the store in KIRI_DATA_DIR, the agent's data fixed at /var/lib/kiri; its idle sleep
        # (KIRI_IDLE_SECS, 60 s) left as it ships, as on macOS.
        e = base_env({"KIRI_SOCKET": self.sock, "KIRI_DATA_DIR": self.data, "HOME": "/var/lib/kiri-h2h-home"})
        os.makedirs("/var/lib/kiri-h2h-home", exist_ok=True)
        e.update(self.extra)
        return e

    def api(self, method, path):
        try:
            return _api_unix(self.sock, method, path)
        except OSError:
            return 0, b""

    def daemon_up(self):
        return self.api("GET", "/_ping")[0] == 200

    # KIRI-LINUX: how the daemon is started
    def start_daemon(self):
        if self.daemon_up():
            return
        os.makedirs(self.data, exist_ok=True)
        os.makedirs(os.path.dirname(self.sock), exist_ok=True)
        logf = open(os.path.join(WORK, "kiri-linux-daemon.log"), "a")
        self.proc = subprocess.Popen([os.path.join(self.dir, "kiri"), "daemon"], env=self.daemon_env(), stdin=subprocess.DEVNULL,
                                     stdout=logf, stderr=logf, start_new_session=True, cwd=self.data)   # nice 0: the harness's
        CHILDREN.add(self.proc.pid)
        for _ in range(600):
            if self.daemon_up():
                return
            if self.proc.poll() is not None:
                raise RuntimeError(f"kiri daemon exited with {self.proc.returncode} (see work/kiri-linux-daemon.log)")
            time.sleep(0.1)
        raise RuntimeError("kiri daemon did not answer")

    def start(self):
        vm_event(self.name, "engine+VM start")
        self.start_daemon()
        self.api("POST", "/kiri/wake")
        return self.wait_ready()

    # KIRI-LINUX: how it is put to sleep and woken (the macOS build's API; harmless if absent)
    def vm_stop(self):
        vm_event(self.name, "VM stop")
        self.api("POST", "/kiri/sleep")
        for _ in range(100):
            if not self.agent_pids():
                return
            time.sleep(0.2)

    def vm_wake(self):
        if self.vm_state() == "awake":
            return
        vm_event(self.name, "VM wake")
        self.api("POST", "/kiri/wake")

    # KIRI-LINUX: how it is stopped
    def stop(self):
        vm_event(self.name, "engine+VM stop")
        if self.daemon_up():
            self.api("POST", "/kiri/sleep")
        for pid, role in self.procs().items():
            if role == "daemon":
                try:
                    os.kill(pid, signal.SIGTERM)
                except ProcessLookupError:
                    pass
        self.kill_left(30)
        if self.proc:
            CHILDREN.discard(self.proc.pid)
            try:
                self.proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                pass

    def cold_service_start(self):
        try:
            self.start_daemon()
            return True, ""
        except Exception as e:
            return False, f"{type(e).__name__}: {e}"

    # KIRI-LINUX: where its containers' cgroups are
    def container_cgroups(self, fresh=True):
        """$H2H_KIRI_CGROUP_GLOB if set; else the cgroup of each container's init (`docker inspect` .State.Pid ->
        /proc/<pid>/cgroup), leaving out the root, a .service and the daemon's own. Cached for the process scan;
        fresh=True asks the daemon (only when memory is measured, never in an idle gap)."""
        g = os.environ.get("H2H_KIRI_CGROUP_GLOB")
        if g:
            return sorted(x for x in glob.glob(g) if os.path.exists(os.path.join(x, "cgroup.procs")))
        if not fresh:
            return self._cg
        if not self.agent_pids():
            self._cg = []   # asleep: no container runs, and asking the daemon could wake it
            return []
        rc, o, _, _ = self.docker(["ps", "-q"], timeout=60)
        ids = o.split()
        found = []
        if rc == 0 and ids:
            rc, o, _, _ = self.docker(["inspect", "-f", "{{.State.Pid}}", *ids], timeout=60)
            mine = {lh.cgroup_of(pid) for pid, r in self.procs().items() if r == "daemon"}
            for x in o.split():
                if not x.isdigit() or x == "0":
                    continue
                cg = lh.cgroup_of(int(x))
                if not cg or cg == "/" or cg.endswith(".service") or cg in mine:
                    continue
                d = lh.CG + cg
                if d not in found:
                    found.append(d)
        self._cg = found
        return found

    def data_paths(self):
        # The daemon's store (blobs, state, logs), and the agent's own data, fixed at /var/lib/kiri on Linux
        # (unpacked layers, containers' writable layers, volumes): both are what Kiri keeps on the host.
        return [self.data, "/var/lib/kiri"]

    def install_paths(self):
        return [os.path.join(self.dir, "kiri"), os.path.join(self.dir, "kiri-init")]

    def version(self):
        v = _first_line([os.path.join(self.dir, "kiri"), "--version"])
        return {"version": v or "?", "binaries sha256/16": {b: _sha16(os.path.join(self.dir, b)) for b in ("kiri", "kiri-init")},
                "run as": f"`{self.dir}/kiri daemon` as root, env {self.extra or '{}'}; socket {self.sock}; data {self.data}",
                "source": "Kiri 0.2.2 Linux release"}


ALL = {"doze": LinuxDoze, "kiri": LinuxKiri, "dockerd": LinuxDockerd}
