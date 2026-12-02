#!/usr/bin/env python3
"""run.py: Doze Containers against Kiri, Colima and Podman on this Mac. See README.md.

  python3 run.py [--product doze,kiri,colima,podman] [--section 1,...,9] [--dry-run] [--wait-idle] [--threshold 3.0]
                 [--out results/NAME] [--refresh-assets] [--report-only results/NAME]

One product at a time: the others of ours are stopped first (never the user's default Colima). Results go to
results/<timestamp>/<product>/<section>.json and REPORT.md is rewritten from every JSON in the folder, so products can
be run in separate invocations into the same --out.

On a Linux host (as root): products doze, kiri, dockerd (products_linux.py; host helpers in linuxhost.py); also
  [--runs N] (repetitions of every timing row) [--idle-short] (section 2's long idle gap 120 s, not 300 s), on both.
"""
import argparse, json, os, signal, sys, time, traceback
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from common import *
import common
from products import ALL
from sections import SECTIONS, Sizes, rm_ours, pull_all
import report

NET_SECTIONS = ("8", "9")   # the sections whose rows reach a registry: only they wait for names to resolve

ORDER = ["doze", "kiri", "colima", "podman"]
if LINUX:
    # A Linux host: Doze, Kiri's Linux engine and the distribution's dockerd (products_linux.py), as root
    from products_linux import ALL
    ORDER = ["doze", "kiri", "dockerd"]


def stop_all_ours(except_=None):
    for name in ORDER:
        if name == except_:
            continue
        p = ALL[name]()
        try:
            if (p.active() if LINUX else p.procs()):
                log(f"stopping {name} (ours) so that one product runs at a time")
                p.stop()
        except Exception as e:
            log(f"  could not stop {name}: {e}")


def save_events(out):
    with common._lock:
        ev = list(VM_EVENTS)
    path = os.path.join(out, "vm_events.json")
    old = json.load(open(path)) if os.path.exists(path) else []
    seen = {(e["epoch"], e["product"], e["kind"], e["source"], e["detail"]) for e in old}
    old += [e for e in ev if (e["epoch"], e["product"], e["kind"], e["source"], e["detail"]) not in seen]
    json.dump(old, open(path, "w"), indent=1)


def run_product(name, secs, args, out):
    p = ALL[name]()
    z = Sizes(args.dry_run, out, runs=args.runs, idle_long=120 if args.idle_short else None)
    d = os.path.join(out, name); os.makedirs(d, exist_ok=True)
    stop_all_ours(except_=name)
    if name == "doze":
        if args.refresh_assets:
            p.stop()     # so that the new helper, kernel and agent are the ones started
        p.prepare(refresh_assets=args.refresh_assets)
    wait_dns()
    log(f"== {name}: start")
    watcher = VmWatcher(p); watcher.start()
    try:
        t = time.time()
        if not p.start():
            raise RuntimeError("the Docker socket did not answer after start")
        meta = {"version": p.version(), "started in s": round(time.time() - t, 1)}
        log(f"   images: {pull_all(p)}")
        meta["images"] = "pulled once before measuring"
        json.dump(meta, open(os.path.join(d, "product.json"), "w"), indent=1)
        for s in secs:
            title, fn = SECTIONS[s]
            res = {"section": s, "title": title, "product": name, "dry_run": args.dry_run}
            ok_dns, waited_dns, why_dns = wait_dns() if s in NET_SECTIONS else (True, 0, "not needed: no registry")
            res["dns"] = {"ok": ok_dns, "waited_s": waited_dns, "reason": why_dns}
            if args.wait_idle:
                allow = [x for x in args.allow_busy.split(",") if x]
                ok, waited, why = wait_idle(p.pids, args.threshold, max_wait=args.idle_timeout, allow=allow)
                res["idle_wait"] = {"ok": ok, "waited_s": waited, "reason": why, "threshold": args.threshold, "allowed busy": allow}
            if common.LINUX and s in ("1", "3", "7"):
                # The memory sections start from an empty page cache. A page is charged to the cgroup that first
                # touched it (Documentation/admin-guide/cgroup-v2.rst, "Memory Ownership"): an engine that unpacked
                # an image's files at pull time has them charged to its own service, and a container reading them
                # later is charged nothing, while an engine that reads layers through EROFS charges the container.
                # Measured 1 Dec: postgres:16 after its workload 109 MB under Kiri and 135 MB under Doze with warm
                # caches; 174 MB and 135 MB from an empty cache. Dropping it before each memory section measures
                # every product from the same start.
                subprocess.run(["sync"]); open("/proc/sys/vm/drop_caches", "w").write("3\n")
                res["caches"] = "page cache dropped at the section's start (sync; drop_caches=3)"
            res["env_start"] = load_snapshot()
            log(f"-- {name} section {s} {title}: load {res['env_start']['load1']}")
            common.SECTION = s
            t = time.time()
            try:
                if not ok_dns:
                    raise RuntimeError("name resolution failing: not measured (" + why_dns + ")")
                res["rows"] = fn(p, z)
            except Exception as e:
                res["error"] = f"{type(e).__name__}: {e}"; res["traceback"] = traceback.format_exc()[-2000:]
                log("   ERROR", res["error"])
                try:
                    rm_ours(p)
                except Exception:
                    pass
            res["seconds"] = round(time.time() - t, 1)
            res["env_end"] = load_snapshot()
            res["dns_end_ok"] = dns_ok()[0]
            json.dump(res, open(os.path.join(d, f"s{s}.json"), "w"), indent=1)
            log(f"   section {s} took {res['seconds']} s; load at end {res['env_end']['load1']}")
            save_events(out)
    finally:
        try:
            rm_ours(p)
        except Exception:
            pass
        log(f"== {name}: stop")
        p.stop()
        time.sleep(3)
        watcher.stop()
        save_events(out)


def main():
    ap = argparse.ArgumentParser()
    # The competition is Kiri only for now (owner, 1 Dec); colima and podman can still be named.
    ap.add_argument("--product", default="doze,kiri,dockerd" if LINUX else "doze,kiri")
    ap.add_argument("--section", default="1,2,3,4,5,6,7,8,9")
    ap.add_argument("--dry-run", action="store_true")
    ap.add_argument("--wait-idle", action="store_true")
    ap.add_argument("--threshold", type=float, default=3.0)
    ap.add_argument("--idle-timeout", type=int, default=4 * 3600)
    ap.add_argument("--allow-busy", default="", help="comma-separated command substrings left out of the >20%% CPU check (recorded in the report)")
    ap.add_argument("--out")
    ap.add_argument("--refresh-assets", action="store_true")
    ap.add_argument("--report-only")
    ap.add_argument("--runs", type=int, help="repetitions of every timing row (default 10; cold pulls at most this)")
    ap.add_argument("--idle-short", action="store_true", help="section 2's long idle gap 120 s instead of 300 s (the row's name says which)")
    args = ap.parse_args()
    if args.report_only:
        print(report.write(args.report_only)); return
    # The load rule: every command that makes load runs at nice 10 (common.run); the products' daemons and VMs are
    # started at nice 0, as a user's would be, which needs this harness itself at nice 0 (a user cannot lower it).
    if LINUX and os.geteuid() != 0:
        raise SystemExit("on Linux the harness runs as root (sudo python3 run.py ...): it starts and stops systemd units and reads /proc")
    if os.nice(0) != 0:
        log(f"WARNING: the harness runs at nice {os.nice(0)}: the products' daemons inherit it. Run it from a terminal in the foreground (zsh's BG_NICE adds 5 to background jobs).")
    if args.wait_idle:
        def row_gate():
            # Names must resolve only for the rows that reach a registry (section 8's battery, section 9's pulls).
            # Before 2 Dec every row waited for DNS, silently, up to --idle-timeout: a night of failing lookups in
            # the Linux VM held each of dockerd's "after 120 s idle" runs on kernel 6.8 for 4 h, in a section that
            # never touches the network. It now says why it waits, once a minute.
            t0 = time.time(); said = 0.0
            need_dns = getattr(common, "SECTION", None) in NET_SECTIONS
            while time.time() - t0 < args.idle_timeout:
                l1, l5, _ = os.getloadavg()
                dns, why = dns_ok() if need_dns else (True, "")
                if l1 < args.threshold and l5 < args.threshold and dns:
                    return
                if time.time() - said >= 60:
                    said = time.time()
                    log("  row gate waiting:", f"load {l1:.2f}/{l5:.2f}" + ("" if dns else f"; DNS: {why}"))
                time.sleep(10)
            log(f"  row gate: gave up after {args.idle_timeout} s; the row runs anyway")
        common.GATE = row_gate
    ensure_docker_config()
    out = args.out or os.path.join(H, "results", time.strftime("%Y%m%d-%H%M") + ("-dry" if args.dry_run else ""))
    os.makedirs(out, exist_ok=True)
    meta_path = os.path.join(out, "meta.json")
    meta = json.load(open(meta_path)) if os.path.exists(meta_path) else {"invocations": []}
    if LINUX:
        meta["machine"] = linuxhost.machine()
    else:
        meta["machine"] = {k: subprocess.run(c, capture_output=True, text=True).stdout.strip() for k, c in {
            "model": ["sysctl", "-n", "hw.model"], "chip": ["sysctl", "-n", "machdep.cpu.brand_string"], "cores": ["sysctl", "-n", "hw.ncpu"],
            "memory bytes": ["sysctl", "-n", "hw.memsize"], "macOS": ["sw_vers", "-productVersion"], "docker CLI": ["docker", "--version"],
            "compose": ["docker", "compose", "version", "--short"]}.items()}
    meta["invocations"].append({"at": time.strftime("%Y-%m-%d %H:%M:%S"), "argv": sys.argv[1:], "nice": os.nice(0)})
    json.dump(meta, open(meta_path, "w"), indent=1)

    def on_signal(sig, frame):
        raise KeyboardInterrupt(f"signal {sig}")
    signal.signal(signal.SIGTERM, on_signal); signal.signal(signal.SIGINT, on_signal)
    secs = [s.strip() for s in args.section.split(",") if s.strip()]
    try:
        for name in [x.strip() for x in args.product.split(",") if x.strip()]:
            run_product(name, secs, args, out)
    except KeyboardInterrupt as e:
        log("interrupted:", e)
    finally:
        kill_children()
        print(report.write(out))


if __name__ == "__main__":
    main()
