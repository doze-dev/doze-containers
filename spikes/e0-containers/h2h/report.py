"""REPORT.md from a results folder: one table per section with a column per product, the load at measurement, VM
starts and stops, and "Doze against Kiri" with WORSE rows first (and "Doze against dockerd" when dockerd, a Linux
host's product, has results)."""
import glob, json, os
from collections import Counter

ORDER = ["doze", "kiri", "colima", "podman", "dockerd"]
SKIP_SUMMARY = ("background", "VM state", "agent state", "docker system df", "install size", "copy 20,000")
RIVALS = (("kiri", "Kiri"), ("dockerd", "dockerd"))   # "Doze against ...": Kiri always, dockerd when it has results
EXACT_UNITS = ("processes", "runs", "containers", "steps")


def load(out):
    data = {}
    for f in glob.glob(os.path.join(out, "*", "s*.json")):
        r = json.load(open(f))
        data.setdefault(r["section"], {})[r["product"]] = r
    prods = [p for p in ORDER if any(p in v for v in data.values())]
    return data, prods


def fmt(v):
    if v is None:
        return "-"
    if isinstance(v, float):
        return f"{v:,.1f}" if abs(v) >= 10 else f"{v:.2f}"
    return f"{v:,}" if isinstance(v, int) else str(v)


def cell(row):
    if row is None:
        return "(not measured)"
    if "unsupported" in row:
        return "not supported: " + row["unsupported"]
    if "median" in row:
        s = f"{fmt(row['median'])} {row['unit']}"
        if row["n"] > 1:
            s += f" (worst {fmt(row['worst'])}, ±{fmt(row['mad'])}, n={row['n']})"
        if row.get("failures"):
            s += f"; {row['failures']} failed: {row['errors'][0][:60]}"
        if row.get("note"):
            s += f"; {row['note'][:90]}"
        return s
    if row.get("n") == 0:
        return "no value: " + "; ".join(row.get("errors", ["every run failed"]))[:120]
    if "value" in row:
        return str(row["value"]).replace("\n", " / ")[:160]
    return "?"


def compare(d, k):
    """equal / better / WORSE for Doze against Kiri, and the tolerance used."""
    if d is None or k is None:
        return None, ""
    if "unsupported" in d and "unsupported" not in k and "median" in k:
        return "WORSE", "Doze does not support it"
    if "unsupported" in k and "median" in d:
        return "Doze only", ""
    if "median" not in d or "median" not in k:
        if "median" in k and d.get("n") == 0:
            return "WORSE", "every Doze run failed"
        return None, ""
    a, b = d["median"], k["median"]
    if d["unit"] in EXACT_UNITS:
        tol = 0.0
    elif d["n"] == 1 and k["n"] == 1:
        tol = 0.10 * abs(b)
    else:
        tol = max(2 * max(d["mad"], k["mad"]), 0.05 * abs(b))
    diff = a - b
    if abs(diff) <= tol:
        v = "equal"
    else:
        lower_better = d["better"] == "lower"
        v = "better" if (diff < 0) == lower_better else "WORSE"
    return v, f"±{fmt(tol)}"


def write(out):
    data, prods = load(out)
    from sections import SECTIONS
    meta = json.load(open(os.path.join(out, "meta.json"))) if os.path.exists(os.path.join(out, "meta.json")) else {}
    dry = any(r.get("dry_run") for v in data.values() for r in v.values())
    problems = []
    for s, v in data.items():
        for p, r in v.items():
            iw = r.get("idle_wait")
            if dry:
                continue
            if not iw:
                problems.append(f"{p} s{s}: run without --wait-idle")
            elif not iw["ok"]:
                problems.append(f"{p} s{s}: never idle ({iw['reason'][:80]})")
            elif r["env_end"]["load1"] >= iw["threshold"]:
                problems.append(f"{p} s{s}: load {r['env_end']['load1']} at the end")
            if not r.get("dns", {}).get("ok", True) or not r.get("dns_end_ok", True):
                problems.append(f"{p} s{s}: DNS failing")
            if r.get("error"):
                problems.append(f"{p} s{s}: error")
            for k, row in (r.get("rows") or {}).items():
                m = (row or {}).get("mac_start") if isinstance(row, dict) else None
                if m and iw and m["load1"] >= iw["threshold"]:
                    problems.append(f"{p} s{s} row '{k[:40]}': load {m['load1']} at its start")
    L = []
    if dry:
        L.append("# Head-to-head: DRY RUN, NOT VALID\n\nA dry run (2 runs each, small sizes) on a busy machine: it shows that every section runs, and the numbers do not count.\n")
    elif problems:
        L.append("# Head-to-head: NOT FINAL\n\nThis report is not final because: " + "; ".join(problems[:20]) + "\n")
    else:
        allowed = sorted({a for v in data.values() for x in v.values() for a in (x.get("idle_wait") or {}).get("allowed busy", [])})
        L.append("# Head-to-head: final\n\nEvery section ran with the machine idle (load below the threshold at its start and end, nothing else above 20% of a core) and names resolving."
                 + (f" Left out of the 20% check by --allow-busy: {', '.join(allowed)}." if allowed else "") + "\n")
    m = meta.get("machine", {})
    linux = m.get("platform") == "linux"
    if linux:
        L.append(f"Machine (Linux host): {m.get('chip', '?')}, {m.get('cores', '?')} cores, {int(m.get('memory bytes', 0) or 0) >> 30} GB, {m.get('OS', '?')}, kernel {m.get('kernel', '?')} ({m.get('arch', '')}, {m.get('virtualization', '') or 'virtualization ?'}); {m.get('docker CLI', '')}; Compose {m.get('compose', '')}.\n")
        L.append("Each cell: median (worst, ± median absolute deviation, n runs). Memory on Linux: PSS of the product's processes "
                 "(/proc/<pid>/smaps_rollup; Doze: daemon and agent; dockerd: dockerd, containerd, shims, docker-proxy; Kiri: kiri, kiri-init) "
                 "plus memory.current of its containers' cgroups; each memory row's note gives the split. The agent (doze-guest, kiri-init) "
                 "stands for the VM: 'agent stopped' is `dzc-test engine stop` (Doze), Kiri's sleep; dockerd never sleeps. CPU is utime+stime "
                 "from /proc/<pid>/stat. Every row uses the docker CLI on each product's Docker API socket. Start rows through the timestamping "
                 "proxy (`../idle/tsproxy.py` on CLOCK_MONOTONIC, about 1-2 ms) are split into the docker CLI's own launch and the engine's part "
                 "(first connection to the last byte back). Every row records the host's load and memory (/proc/meminfo) beside it.\n")
    else:
        L.append(f"Machine: {m.get('chip', '?')}, {m.get('cores', '?')} cores, {int(m.get('memory bytes', 0) or 0) >> 30} GB, macOS {m.get('macOS', '?')}; {m.get('docker CLI', '')}; Compose {m.get('compose', '')}.\n")
        L.append("Each cell: median (worst, ± median absolute deviation, n runs). Memory is macOS `footprint` of every process of the product. "
             "Podman's start and soak rows use the `podman` CLI; every other row uses the docker CLI on each product's Docker API socket. "
             "Start rows through the timestamping proxy (`../idle/tsproxy.py`, about 1-2 ms) are split into the docker CLI's own launch "
             "(launch to its first connection: the Mac's cost, the same for every product) and the engine's part (first connection to the last byte back). "
             "Every row records the Mac's load and memory (free, compressor, swap) beside it: on a Mac short of memory that dominates after-idle timings.\n")
    # versions
    L.append("## Products\n\n| | " + " | ".join(prods) + " |\n|---|" + "---|" * len(prods))
    vers = {p: json.load(open(os.path.join(out, p, "product.json"))) if os.path.exists(os.path.join(out, p, "product.json")) else {} for p in prods}
    L.append("| version | " + " | ".join("; ".join(f"{k}: {v}" for k, v in vers[p].get("version", {}).items())[:400].replace("|", "/") for p in prods) + " |\n")
    head_len = len(L)
    # summary rows collected while writing tables, per rival
    summaries = {r: [] for r, _ in RIVALS}
    for s in sorted(data, key=int):
        v = data[s]
        title = SECTIONS[s][0]
        L.append(f"## {s}. {title}\n")
        L.append("| | " + " | ".join(prods) + " |\n|---|" + "---|" * len(prods))
        L.append("| load at start / end (1 min) | " + " | ".join(f"{v[p]['env_start']['load1']} / {v[p]['env_end']['load1']}" if p in v else "-" for p in prods) + " |")
        L.append("| section took | " + " | ".join(f"{v[p]['seconds']:.0f} s" if p in v else "-" for p in prods) + " |")
        errs = {p: v[p].get("error") for p in prods if p in v and v[p].get("error")}
        if errs:
            L.append("| ERROR | " + " | ".join((errs.get(p) or "")[:150].replace("|", "/") for p in prods) + " |")
        keys = []
        for p in prods:
            for k in (v.get(p, {}).get("rows") or {}):
                if k not in keys and k not in ("battery", "differential"):
                    keys.append(k)
        for k in keys:
            rows = {p: (v.get(p, {}).get("rows") or {}).get(k) for p in prods}
            L.append(f"| {k} | " + " | ".join(cell(rows[p]).replace("|", "/") for p in prods) + " |")
            if not any(x in k for x in SKIP_SUMMARY):
                for rv, summary in summaries.items():
                    verdict, tol = compare(rows.get("doze"), rows.get(rv))
                    if verdict:
                        summary.append((verdict, f"{s}. {k}", cell(rows["doze"]), cell(rows[rv]), tol))
        L.append("")
        if linux:
            L.append("<details><summary>The host at each row: 1-min load at the row's start, free and available memory, page cache, swap in use</summary>\n")
        else:
            L.append("<details><summary>The Mac at each row: 1-min load at the row's start, free memory, compressor, swap in use</summary>\n")
        L.append("| row | " + " | ".join(prods) + " |\n|---|" + "---|" * len(prods))
        def ms_(row):
            if not isinstance(row, dict) or "mac" not in row:
                return "-"
            m = row.get("mac_start") or row["mac"]
            if "available_mb" in m:
                return f"load {m['load1']}, free {m['free_mb']} MB, available {m['available_mb']} MB, cached {m['cached_mb'] / 1024:.1f} GB, swap {(m['swap_used_mb'] or 0) / 1024:.1f} GB ({m['at']})"
            return f"load {m['load1']}, free {m['free_mb']} MB, compr. {m['compressor_mb'] / 1024:.1f} GB, swap {(m['swap_used_mb'] or 0) / 1024:.1f} GB ({m['at']})"
        for k in keys:
            L.append(f"| {k} | " + " | ".join(ms_((v.get(p, {}).get("rows") or {}).get(k)) for p in prods) + " |")
        L.append("\n</details>\n")
        if s == "3":
            L.append("Memory after the soak: see section 7 (footprint right after, and after the idle that follows).\n")
        if s == "8":
            L += battery_tables(v, prods, summaries)
    # Doze against Kiri (always), and against dockerd (when it has results)
    rank = {"WORSE": 0, "Doze only": 3, "equal": 2, "better": 1}
    for rv, label in reversed(RIVALS):
        if rv != "kiri" and rv not in prods:
            continue
        summary = summaries[rv]
        summary.sort(key=lambda x: rank.get(x[0], 9))
        L.insert(head_len, f"## Doze against {label}\n\nEqual means within the noise: twice the larger median absolute deviation of the two, at least 5% (10% for single "
                    f"measurements; exact for counts). WORSE rows first.\n\n| verdict | row | Doze | {label} | tolerance |\n|---|---|---|---|---|\n" +
                 "\n".join(f"| {a} | {b} | {c[:110]} | {d[:110]} | {e} |" for a, b, c, d, e in summary) + "\n")
    # VM starts and stops
    evp = os.path.join(out, "vm_events.json")
    ev = json.load(open(evp)) if os.path.exists(evp) else []
    c = Counter((e["product"], e["source"], e["kind"]) for e in ev)
    if linux:
        L.append("## Engine and agent starts and stops caused by this run\n\n'requested' = the harness asked; 'observed' = the product's agent "
                 "process (doze-guest, kiri-init) appeared or went (includes a product's own idle sleep and a wake by `docker run`); dockerd has no agent, "
                 "so only its requested starts and stops. 'VM' in the columns means the agent. Times in `vm_events.json`.\n")
    else:
        L.append("## VM starts and stops caused by this run\n\nStarting and stopping VMs reconfigures the Mac's network. 'requested' = the harness asked; "
                 "'observed' = the product's VM process appeared or went (includes a product's own idle sleep and a wake by `docker run`). Times in `vm_events.json`.\n")
    L.append("| product | requested | observed VM starts | observed VM stops |\n|---|---|---|---|")
    for p in prods:
        req = ", ".join(f"{k} {n}" for (pp, src, k), n in sorted(c.items()) if pp == p and src == "requested")
        L.append(f"| {p} | {req or '-'} | {c.get((p, 'observed', 'VM start'), 0)} | {c.get((p, 'observed', 'VM stop'), 0)} |")
    if ev:
        L.append(f"\nFirst event {ev[0]['t']}, last {ev[-1]['t']}.")
    L.append("")
    text = "\n".join(L)
    open(os.path.join(out, "REPORT.md"), "w").write(text)
    return os.path.join(out, "REPORT.md")


def battery_tables(v, prods, summaries):
    L = ["### The S2 battery, per step\n", "| step | " + " | ".join(prods) + " |", "|---|" + "---|" * len(prods)]
    steps = []
    for p in prods:
        for st in ((v.get(p, {}).get("rows") or {}).get("battery", {}).get("steps") or {}):
            if st not in steps:
                steps.append(st)
    for st in steps:
        cells = []
        for p in prods:
            x = ((v.get(p, {}).get("rows") or {}).get("battery", {}).get("steps") or {}).get(st)
            cells.append("-" if not x else (x["verdict"] + (": " + x["detail"][:90] if x["verdict"] != "pass" and x["detail"] else "")).replace("|", "/"))
        L.append(f"| {st} | " + " | ".join(cells) + " |")
        d = ((v.get("doze", {}).get("rows") or {}).get("battery", {}).get("steps") or {}).get(st)
        for rv, summary in summaries.items():
            k = ((v.get(rv, {}).get("rows") or {}).get("battery", {}).get("steps") or {}).get(st)
            if d and k and d["verdict"] != k["verdict"] and "pass" in (d["verdict"], k["verdict"]):
                summary.append(("WORSE" if k["verdict"] == "pass" else "better", f"8. battery step {st}", d["verdict"], k["verdict"], ""))
    L.append("")
    ref = (v.get("colima", {}).get("rows") or {}).get("differential")
    if not ref and (v.get("dockerd", {}).get("rows") or {}).get("differential"):
        # a Linux host: the distribution's dockerd is Moby itself
        ref = v["dockerd"]["rows"]["differential"]
        L.append("### Differential: 20 docker CLI commands, against dockerd (Moby, the host's Docker)\n")
    else:
        L.append("### Differential: 20 docker CLI commands, against Colima's Moby\n")
    if not ref:
        L.append("(Colima has not run: no reference yet.)\n")
        return L
    L.append("| case | " + " | ".join(prods) + " |\n|---|" + "---|" * len(prods))
    same = Counter()
    for case, r0 in ref.items():
        cells = []
        for p in prods:
            x = ((v.get(p, {}).get("rows") or {}).get("differential") or {}).get(case)
            if not x:
                cells.append("-"); continue
            bad = [k for k in r0["compare"] if x[k] != r0[k]]
            if not bad:
                same[p] += 1; cells.append("same")
            else:
                cells.append(f"DIFF({','.join(bad)}): rc {x['rc']}; " + (x["out"] if "out" in bad else x["err"])[:70].replace("|", "/").replace("\n", " / "))
        L.append(f"| {case} | " + " | ".join(cells) + " |")
    L.append("| **same as Moby** | " + " | ".join(f"{same[p]} of {len(ref)}" for p in prods) + " |\n")
    for rv, summary in summaries.items():
        if "doze" in prods and rv in prods and rv != "dockerd":   # dockerd is the reference itself
            a, b = same["doze"], same[rv]
            summary.append(("equal" if a == b else ("better" if a > b else "WORSE"), "8. differential: cases the same as Moby", str(a), str(b), "exact"))
    return L
