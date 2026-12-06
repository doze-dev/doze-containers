"""The four products: how each is started, stopped, reached and found among the Mac's processes.

Only our own instances are ever touched: Doze with its own data and run directories, Kiri headless with its own HOME,
data directory and socket, the Colima profile `doze-h2h` (never `default`), the podman machine `doze-h2h`.
"""
import glob, hashlib, json, os, re, shutil, socket, subprocess, time
from common import *

PROFILE = "doze-h2h"
HOME = os.path.expanduser("~")


def _api_unix(sock, method, path, timeout=30):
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
    status = int(head.split()[1]) if head else 0
    return status, body


class Product:
    name = "?"
    cli = ["docker"]          # the CLI a user of this product types; the Docker API socket serves everything else
    cli_note = ""
    sleep_label = False       # Doze's per-container sleep

    def docker_host(self):
        raise NotImplementedError

    def env(self):
        return base_env({"DOCKER_HOST": self.docker_host()})

    def docker(self, args, timeout=600, input=None, cli=None, host=None):
        env = self.env()
        if host:
            env["DOCKER_HOST"] = host
        return run((cli or ["docker"]) + list(args), env=env, timeout=timeout, input=input)

    def native(self, args, timeout=600):
        """The product's own CLI (podman for Podman, docker for the rest)."""
        return run(self.cli + list(args), env=self.env(), timeout=timeout)

    def ready(self):
        rc, _, _, _ = self.docker(["version", "--format", "{{.Server.Version}}"], timeout=30)
        return rc == 0

    def wait_ready(self, secs=180):
        end = time.time() + secs
        while time.time() < end:
            if self.ready():
                return True
            time.sleep(1)
        return False

    # to be provided
    def start(self): ...          # engine and VM up, Docker socket answering
    def stop(self): ...           # everything of ours stopped (data kept)
    def vm_stop(self): ...        # the VM stopped as the product's user would stop it, the engine left as it is
    def vm_wake(self): ...
    def vm_state(self): return "?"
    def _procs(self): return {}   # pid -> role
    def data_paths(self): return []
    def install_paths(self): return []
    def version(self): return {}
    def cold_prefix(self): return None   # a command a user must run first after a stop (Colima, Podman)

    def pids(self):
        return list(self.procs().keys())

    def procs(self):
        return {pid: role for pid, role in self._procs().items() if pid != os.getpid()}


# ---------------------------------------------------------------------------------------------- Doze
def dirs_under(home, tmp=None):
    """doze-containers-client's Dirs::under: (DATA, RUN, the daemon's log) under a Doze home on macOS."""
    containers = os.path.join(home, "containers")
    run = os.path.join(containers, "run")
    if len(os.fsencode(os.path.join(run, "engine.sock"))) > 103:   # a Unix socket's path on macOS
        h = 0xcbf29ce484222325
        for byte in os.fsencode(home):   # FNV-1a 64 of the home's bytes, as given
            h = ((h ^ byte) * 0x100000001b3) & 0xFFFFFFFFFFFFFFFF
        run = os.path.join(tmp or os.environ.get("TMPDIR") or "/tmp", f"doze-containers-{h:016x}")
    return os.path.join(containers, "data"), run, os.path.join(containers, "logs", "engine.log")


class Doze(Product):
    name = "doze"
    sleep_label = True

    def __init__(self):
        # Our own Doze home, in the product's layout under it (W3; doze-containers-client's Dirs::under): DATA
        # <home>/containers/data, RUN <home>/containers/run or, when its socket's path would pass 103 bytes (it does
        # here), $TMPDIR/doze-containers-<FNV-1a of the home>, the daemon's log <home>/containers/logs/engine.log.
        # DOZE_H2H_HOME names another home; DOZE_CONTAINERS_DATA/RUN, when set, still win.
        self.home = os.environ.get("DOZE_H2H_HOME", os.path.join(WORK, "doze", "home"))
        data, rundir, self.log = dirs_under(self.home)
        self.data = os.environ.get("DOZE_CONTAINERS_DATA", data)
        self.rundir = os.environ.get("DOZE_CONTAINERS_RUN", rundir)
        self.assets = os.path.join(WORK, "doze", "assets")
        self.dzc = os.path.join(REPO, "target-h2h", "release", "dzc-test")

    def docker_host(self):
        return f"unix://{self.rundir}/docker.sock"

    def env(self):
        e = super().env()
        e.update({"DOZE_HOME": self.home,
                  "DOZE_CONTAINERS_DATA": self.data, "DOZE_CONTAINERS_RUN": self.rundir, "DOZE_CONTAINERS_ASSETS": self.assets,
                  # the Docker CLI cannot start the daemon (launchd will): told to stay; guest size given explicitly
                  "DOZE_CONTAINERS_DAEMON_ARGS": "--idle-exit-secs never --memory 2048 --cpus 4"})
        return e

    def prepare(self, refresh_assets=False):
        """Our copy of the assets. --refresh-assets takes the newest set `cargo xtask containers-assets` built
        (target/containers-assets/*/, the one with the newest manifest.json), manifest included."""
        self._move_old_store()
        os.makedirs(self.data, exist_ok=True)
        sets = glob.glob(os.path.join(REPO, "target", "containers-assets", "*", "manifest.json"))
        if refresh_assets or not os.path.exists(os.path.join(self.assets, "doze-vmm")):
            if not sets:
                raise SystemExit("no asset set: cargo xtask containers-assets")
            src = os.path.dirname(max(sets, key=os.path.getmtime))
            os.makedirs(self.assets, exist_ok=True)
            for f in ("doze-vmm", "Image", "initramfs.cpio", "manifest.json"):
                shutil.copy2(os.path.join(src, f), os.path.join(self.assets, f))
        if not os.path.exists(self.dzc):
            raise SystemExit(f"{self.dzc} missing: cargo build --release -p doze-containers --target-dir target-h2h -j 4")

    def _move_old_store(self):
        """The one-time move of the harness's store from before W3 (work/doze/data) into its home's layout: a rename
        within work/, so the images fetched are kept. Only when nothing of ours runs on it."""
        old = os.path.join(WORK, "doze", "data")
        if old == self.data or not os.path.isdir(old) or os.path.exists(self.data):
            return
        if any(old in r["cmd"] for r in ps_table().values()) or vz_pids_with([old]):
            raise SystemExit(f"{old} is in use: stop its engine, then run again to move it to {self.data}")
        os.makedirs(os.path.dirname(self.data), exist_ok=True)
        os.rename(old, self.data)
        print(f"moved the store from before W3: {old} -> {self.data}", flush=True)

    def dzc_(self, *a, timeout=120):
        return run([self.dzc, *a], env=self.env(), timeout=timeout, nice=0)   # dzc-test starts the daemon: nice 0

    def status(self):
        rc, out, _, _ = self.dzc_("engine", "status")
        try:
            return json.loads(out)["engine"]
        except Exception:
            return {}

    def start(self):
        vm_event(self.name, "engine+VM start")
        self.prepare()
        self.dzc_("engine", "status"); self.dzc_("engine", "wake", timeout=180)
        return self.wait_ready()

    def vm_stop(self):
        vm_event(self.name, "VM stop")
        self.dzc_("engine", "stop", timeout=120)
        for _ in range(100):
            if self.vm_state() == "asleep" and not vz_pids_with([self.data]):
                return
            time.sleep(0.2)

    def vm_wake(self):
        if self.vm_state() == "awake":
            return
        vm_event(self.name, "VM wake")
        self.dzc_("engine", "wake", timeout=180)

    def vm_state(self):
        return self.status().get("vm", "no daemon")

    def stop(self):
        vm_event(self.name, "engine+VM stop")
        self.dzc_("engine", "stop", timeout=120)
        subprocess.run(["pkill", "-f", f"doze-containersd --data {self.data}"])
        for _ in range(50):
            if not self.procs():
                return
            time.sleep(0.2)

    def _procs(self):
        t = ps_table(); out = {}
        for pid, r in t.items():
            if is_tool(r["cmd"]):
                continue
            if self.rundir in r["cmd"] and ("doze-containersd" in r["cmd"] or "doze-vmm" in r["cmd"]):
                out[pid] = "daemon" if "doze-containersd" in r["cmd"] else "vmm helper"
        for pid in vz_pids_with([self.data], t):
            out[pid] = "VM (Virtualization.framework)"
        return out

    def data_paths(self):
        return [self.data]

    def install_paths(self):
        return [self.assets, os.path.join(REPO, "target-h2h", "release", "dzc-test"), os.path.join(REPO, "target-h2h", "release", "doze-containersd")]

    def version(self):
        rev = subprocess.run(["git", "-C", REPO, "rev-parse", "--short", "HEAD"], capture_output=True, text=True).stdout.strip()
        dirty = subprocess.run(["git", "-C", REPO, "status", "--porcelain", "--", "crates/doze-containers", "crates/doze-guest"], capture_output=True, text=True).stdout
        sums = {}
        for f in ("doze-vmm", "Image", "initramfs.cpio"):
            p = os.path.join(self.assets, f)
            if os.path.exists(p):
                sums[f] = hashlib.sha256(open(p, "rb").read()).hexdigest()[:16]
        b = os.path.join(REPO, "target-h2h", "release", "doze-containersd")
        newest = lambda d: max((os.path.getmtime(os.path.join(r, f)) for r, _, fs in os.walk(d) for f in fs if f.endswith((".rs", ".swift"))), default=0)
        ag = os.path.join(self.assets, "initramfs.cpio")
        stale = []
        if os.path.exists(ag) and newest(os.path.join(REPO, "crates", "doze-guest", "src")) > os.path.getmtime(ag):
            stale.append("the agent (crates/doze-guest/src is newer than the initramfs)")
        vm = os.path.join(self.assets, "doze-vmm")
        if os.path.exists(vm) and newest(os.path.join(REPO, "crates", "doze-containers", "vmm")) > os.path.getmtime(vm):
            stale.append("the helper")
        if os.path.exists(b) and newest(os.path.join(REPO, "crates", "doze-containers", "src")) > os.path.getmtime(b):
            stale.append("the daemon (rebuild target-h2h)")
        return {"older than their sources": ", ".join(stale) or "none",
                "assets dated": {f: time.strftime("%m-%d %H:%M", time.localtime(os.path.getmtime(os.path.join(self.assets, f)))) for f in ("doze-vmm", "Image", "initramfs.cpio") if os.path.exists(os.path.join(self.assets, f))},"git": rev, "working tree has uncommitted changes in the engine crates": bool(dirty.strip()),
                "daemon built": time.strftime("%Y-%m-%d %H:%M", time.localtime(os.path.getmtime(b))) if os.path.exists(b) else None,
                "assets sha256/16": sums, "guest": "4 CPUs, 2048 MiB (--cpus 4 --memory 2048)",
                "source": "this repository; assets from spikes/e0-containers/engine/out/assets"}


# ---------------------------------------------------------------------------------------------- Kiri
class Kiri(Product):
    name = "kiri"
    APP = "/Applications/Kiri.app/Contents/MacOS/kiri"

    def __init__(self):
        self.base = os.path.join(WORK, "kiri")
        self.sock = f"/tmp/h2h-{UID}/kiri.sock"
        self.proc = None

    def docker_host(self):
        return f"unix://{self.sock}"

    def daemon_env(self):
        return base_env({"HOME": os.path.join(self.base, "home"), "KIRI_DATA_DIR": os.path.join(self.base, "data"),
                         "KIRI_SOCKET": self.sock, "KIRI_HTTP_PORT": "18381", "KIRI_HTTPS_PORT": "18743",
                         "KIRI_CPUS": "4", "KIRI_MEMORY_MIB": "2048"})

    def api(self, method, path):
        try:
            return _api_unix(self.sock, method, path)
        except OSError:
            return 0, b""

    def daemon_up(self):
        return self.api("GET", "/_ping")[0] == 200

    def start_daemon(self):
        if self.daemon_up():
            return
        for d in ("home", "data"):
            os.makedirs(os.path.join(self.base, d), exist_ok=True)
        os.makedirs(os.path.dirname(self.sock), exist_ok=True)
        logf = open(os.path.join(self.base, "daemon.log"), "a")
        self.proc = subprocess.Popen([self.APP, "daemon"], env=self.daemon_env(), stdin=subprocess.DEVNULL, stdout=logf, stderr=logf,
                                     start_new_session=True, cwd=self.base)
        CHILDREN.add(self.proc.pid)
        open(os.path.join(self.base, "daemon.pid"), "w").write(str(self.proc.pid))
        for _ in range(300):
            if self.daemon_up():
                return
            time.sleep(0.1)
        raise RuntimeError("kiri daemon did not answer")

    def start(self):
        vm_event(self.name, "engine+VM start")
        self.start_daemon()
        self.api("POST", "/kiri/wake")
        return self.wait_ready()

    def vm_stop(self):
        vm_event(self.name, "VM stop")
        self.api("POST", "/kiri/sleep")
        for _ in range(100):
            if self.vm_state() == "asleep" and not vz_pids_with([self.base]):
                return
            time.sleep(0.2)

    def vm_wake(self):
        if self.vm_state() == "awake":
            return
        vm_event(self.name, "VM wake")
        self.api("POST", "/kiri/wake")

    def vm_state(self):
        st, body = self.api("GET", "/kiri/resources")
        if st != 200:
            return "no daemon"
        try:
            return "awake" if json.loads(body).get("awake") else "asleep"
        except Exception:
            return "?"

    def stop(self):
        vm_event(self.name, "engine+VM stop")
        if self.daemon_up():
            self.api("POST", "/kiri/sleep")
        for pid, role in self.procs().items():
            if role == "daemon":
                try:
                    os.kill(pid, 15)
                except ProcessLookupError:
                    pass
        for _ in range(50):
            if not self.procs():
                break
            time.sleep(0.2)
        if self.proc:
            CHILDREN.discard(self.proc.pid)

    def _procs(self):
        t = ps_table(); out = {}
        for pid, r in t.items():
            if is_tool(r["cmd"]):
                continue
            if r["cmd"].startswith("/Applications/Kiri.app/"):
                out[pid] = "daemon" if r["cmd"].endswith(" daemon") else "kiri process"
        for pid in vz_pids_with([self.base], t):
            out[pid] = "VM (Virtualization.framework)"
        return out

    def data_paths(self):
        return [self.base]

    def install_paths(self):
        return ["/Applications/Kiri.app"]

    def version(self):
        v = subprocess.run(["defaults", "read", "/Applications/Kiri.app/Contents/Info.plist", "CFBundleShortVersionString"], capture_output=True, text=True).stdout.strip()
        return {"version": v, "source": "https://github.com/libracoder/kiri/releases/tag/v0.2.2 via `brew install --cask libracoder/kiri/kiri`",
                "dmg sha256": "0f0ed39fc08f971c33ead60371c9d58768d993a853407e136f63f62a7edc9864",
                "run as": "headless `kiri daemon` with its own HOME, KIRI_DATA_DIR and KIRI_SOCKET; KIRI_CPUS=4 KIRI_MEMORY_MIB=2048; idle sleep its default (60 s)"}


# ---------------------------------------------------------------------------------------------- Colima
class Colima(Product):
    name = "colima"

    def __init__(self):
        self.lima = os.path.join(HOME, ".colima", "_lima", f"colima-{PROFILE}")

    def docker_host(self):
        return f"unix://{HOME}/.colima/{PROFILE}/docker.sock"

    def colima(self, *a, timeout=600):
        # Colima switches the Docker context on start: with DOCKER_CONFIG private, it switches ours, never the user's
        return run(["colima", *a], env=base_env(), timeout=timeout, cwd=WORK, nice=0)

    def start(self):
        if self.vm_state() == "awake" and self.ready():
            return True
        vm_event(self.name, "engine+VM start")
        rc, out, err, _ = self.colima("start", "--profile", PROFILE, "--cpu", "4", "--memory", "2", "--vm-type", "vz", "--runtime", "docker")
        if rc != 0:
            raise RuntimeError("colima start: " + err[-400:])
        return self.wait_ready()

    def vm_stop(self):
        vm_event(self.name, "VM stop")
        self.colima("stop", "--profile", PROFILE)

    def vm_wake(self):
        self.start()

    def stop(self):
        self.vm_stop()

    def vm_state(self):
        rc, _, _, _ = self.colima("status", "--profile", PROFILE, timeout=60)
        return "awake" if rc == 0 else "stopped"

    def cold_prefix(self):
        return ["colima", "start", "--profile", PROFILE]

    def _procs(self):
        t = ps_table(); out = {}
        for pid, r in t.items():
            if is_tool(r["cmd"]):
                continue
            c = r["cmd"]
            if f"colima-{PROFILE}" in c and "_networks" not in c:
                out[pid] = "lima hostagent" if "hostagent" in c else ("ssh mux" if c.startswith("ssh") else "lima/colima")
            elif re.search(rf"colima .*\b{PROFILE}\b", c) and not c.startswith("ps "):
                out[pid] = "colima"
        for pid in vz_pids_with([self.lima], t):
            out[pid] = "VM (Virtualization.framework)"
        return out

    def data_paths(self):
        return [self.lima, os.path.join(HOME, ".colima", PROFILE)]

    def install_paths(self):
        return [os.path.realpath(p) for p in glob.glob("/opt/homebrew/Cellar/colima/*") + glob.glob("/opt/homebrew/Cellar/lima/*")]

    def version(self):
        v = subprocess.run(["colima", "version"], capture_output=True, text=True).stdout.split("\n")[0]
        lv = subprocess.run(["limactl", "--version"], capture_output=True, text=True).stdout.strip()
        dv = run(["docker", "version", "--format", "{{.Server.Version}}"], env=self.env(), timeout=30)[1].strip()
        return {"version": v, "lima": lv, "docker engine": dv or "(VM not running)", "source": "Homebrew (already installed)",
                "profile": f"{PROFILE}: --cpu 4 --memory 2 --vm-type vz --runtime docker, default mounts (virtiofs)"}


# ---------------------------------------------------------------------------------------------- Podman
class Podman(Product):
    name = "podman"
    cli = ["podman", "--connection", PROFILE]
    cli_note = "podman CLI (its ssh connection to the machine)"
    _sock = None

    def docker_host(self):
        if not self._sock:
            rc, out, _, _ = run(["podman", "machine", "inspect", PROFILE], env=base_env(), timeout=60)
            try:
                self._sock = json.loads(out)[0]["ConnectionInfo"]["PodmanSocket"]["Path"]
            except Exception:
                self._sock = "/nonexistent"
        return f"unix://{self._sock}"

    def podman(self, *a, timeout=600):
        return run(["podman", *a], env=base_env(), timeout=timeout, nice=0)

    def start(self):
        if self.vm_state() != "awake":
            vm_event(self.name, "engine+VM start")
            rc, out, err, _ = self.podman("machine", "start", PROFILE)
            if rc != 0:
                raise RuntimeError("podman machine start: " + (err or out)[-400:])
        return self.wait_ready()

    def vm_stop(self):
        vm_event(self.name, "VM stop")
        self.podman("machine", "stop", PROFILE)

    def vm_wake(self):
        self.start()

    def stop(self):
        self.vm_stop()

    def vm_state(self):
        rc, out, _, _ = self.podman("machine", "inspect", PROFILE, "--format", "{{.State}}", timeout=60)
        return "awake" if out.strip() == "running" else (out.strip() or "?")

    def cold_prefix(self):
        return ["podman", "machine", "start", PROFILE]

    def _procs(self):
        t = ps_table(); out = {}
        for pid, r in t.items():
            if is_tool(r["cmd"]):
                continue
            c = r["cmd"]
            if PROFILE in c and any(k in c for k in ("krunkit", "gvproxy", "vfkit", "podman")) and "colima" not in c and not c.startswith(("ps ", "bash -c")):
                out[pid] = "krunkit (VM)" if "krunkit" in c else ("gvproxy" if "gvproxy" in c else c.split()[0].rsplit("/", 1)[-1])
        for pid in vz_pids_with([os.path.join(HOME, ".local/share/containers/podman/machine")], t):
            out[pid] = "VM (Virtualization.framework)"
        return out

    def data_paths(self):
        return glob.glob(os.path.join(HOME, ".local/share/containers/podman/machine/*/" + PROFILE + "*")) + \
               glob.glob(os.path.join(HOME, ".config/containers/podman/machine/*/" + PROFILE + "*"))

    def install_paths(self):
        return [os.path.realpath(p) for k in ("podman", "krunkit", "libkrun", "libkrunfw") for p in glob.glob(f"/opt/homebrew/Cellar/{k}/*")]

    def version(self):
        v = subprocess.run(["podman", "--version"], capture_output=True, text=True).stdout.strip()
        k = subprocess.run(["brew", "list", "--versions", "krunkit", "libkrun"], capture_output=True, text=True, env=dict(os.environ, HOMEBREW_NO_AUTO_UPDATE="1")).stdout.strip().replace("\n", ", ")
        return {"version": v, "provider": "libkrun (krunkit), Podman 6's default on macOS", "deps": k,
                "source": "Homebrew `brew install podman` (bottle 6.2.1)",
                "machine": f"{PROFILE}: --cpus 4 --memory 2048, rootless (default)"}


# ---------------------------------------------------------------------------------------------- the background
class DefaultColima:
    """The user's own Colima (`default` profile): never touched, only watched, so the report can state the background."""
    lima = os.path.join(HOME, ".colima", "_lima", "colima")

    def _procs(self):
        t = ps_table(); out = {}
        for pid, r in t.items():
            if is_tool(r["cmd"]):
                continue
            c = r["cmd"]
            if "/.colima/_lima/colima/" in c or "/.colima/_lima/_networks/" in c or re.search(r"colima .*\bdefault\b", c):
                out[pid] = "default colima"
        for pid in vz_pids_with([self.lima + "/"], t):
            out[pid] = "default colima VM"
        return out


ALL = {"doze": Doze, "kiri": Kiri, "colima": Colima, "podman": Podman}


DefaultColima.procs = DefaultColima._procs
