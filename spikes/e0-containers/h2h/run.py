#!/usr/bin/env python3
"""run.py: Doze Containers against Kiri, Colima and Podman on this Mac. See README.md.

  python3 run.py [--product doze,kiri,colima,podman] [--section 1,...,9] [--dry-run] [--wait-idle] [--threshold 3.0]
                 [--out results/NAME] [--refresh-assets] [--report-only results/NAME]

One product at a time: the others of ours are stopped first (never the user's default Colima). Results go to
results/<timestamp>/<product>/<section>.json and REPORT.md is rewritten from every JSON in the folder, so products can
be run in separate invocations into the same --out.
"""
import argparse, json, os, signal, sys, time, traceback
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from common import *
import common
from products import ALL
from sections import SECTIONS, Sizes, rm_ours, pull_all
import report

ORDER = ["doze", "kiri", "colima", "podman"]


def stop_all_ours(except_=None):
    for name in ORDER:
        if name == except_:
            continue
        p = ALL[name]()
        try:
            if p.procs():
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
    z = Sizes(args.dry_run, out)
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
            ok_dns, waited_dns, why_dns = wait_dns()
            res["dns"] = {"ok": ok_dns, "waited_s": waited_dns, "reason": why_dns}
            if args.wait_idle:
                allow = [x for x in args.allow_busy.split(",") if x]
                ok, waited, why = wait_idle(p.pids, args.threshold, max_wait=args.idle_timeout, allow=allow)
                res["idle_wait"] = {"ok": ok, "waited_s": waited, "reason": why, "threshold": args.threshold, "allowed busy": allow}
            res["env_start"] = load_snapshot()
            log(f"-- {name} section {s} {title}: load {res['env_start']['load1']}")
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
    ap.add_argument("--product", default="doze,kiri")
    ap.add_argument("--section", default="1,2,3,4,5,6,7,8,9")
    ap.add_argument("--dry-run", action="store_true")
    ap.add_argument("--wait-idle", action="store_true")
    ap.add_argument("--threshold", type=float, default=3.0)
    ap.add_argument("--idle-timeout", type=int, default=4 * 3600)
    ap.add_argument("--allow-busy", default="", help="comma-separated command substrings left out of the >20%% CPU check (recorded in the report)")
    ap.add_argument("--out")
    ap.add_argument("--refresh-assets", action="store_true")
    ap.add_argument("--report-only")
    args = ap.parse_args()
    if args.report_only:
        print(report.write(args.report_only)); return
    # The load rule: every command that makes load runs at nice 10 (common.run); the products' daemons and VMs are
    # started at nice 0, as a user's would be, which needs this harness itself at nice 0 (a user cannot lower it).
    if os.nice(0) != 0:
        log(f"WARNING: the harness runs at nice {os.nice(0)}: the products' daemons inherit it. Run it from a terminal in the foreground (zsh's BG_NICE adds 5 to background jobs).")
    if args.wait_idle:
        def row_gate():
            t0 = time.time()
            while time.time() - t0 < args.idle_timeout:
                l1, l5, _ = os.getloadavg()
                if l1 < args.threshold and l5 < args.threshold and dns_ok()[0]:
                    return
                time.sleep(10)
        common.GATE = row_gate
    ensure_docker_config()
    out = args.out or os.path.join(H, "results", time.strftime("%Y%m%d-%H%M") + ("-dry" if args.dry_run else ""))
    os.makedirs(out, exist_ok=True)
    meta_path = os.path.join(out, "meta.json")
    meta = json.load(open(meta_path)) if os.path.exists(meta_path) else {"invocations": []}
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
