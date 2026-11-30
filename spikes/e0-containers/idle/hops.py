"""hops.py LABEL: our engine's own time in one `docker run`, hop by hop, from the three tsproxy logs (front, control,
streams), warm vs after idle. All times are medians in ms."""
import json, os, re, statistics, sys
W = os.environ["WORK"]; label = sys.argv[1]
def load(n):
    out = []
    for line in open(os.path.join(W, "proxy", n + ".log")):
        p = line.rstrip("\n").split(" ", 4)
        out.append((int(p[0]), p[1], p[2], int(p[3]), p[4] if len(p) > 4 else ""))
    return out
F, C, S = load("front"), load("control"), load("streams")
runs = [json.loads(l) for l in open(os.path.join(W, "runs.jsonl")) if json.loads(l)["label"] == label]
for mode in ("warm", "idle12"):
    rows = []
    for r in (x for x in runs if x["mode"] == mode):
        w = lambda ev: [e for e in ev if r["t0"] <= e[0] <= r["t1"] + 2e6]
        f, c, s = w(F), w(C), w(S)
        st = next(e for e in f if e[2] == "c>s" and re.search(r"/containers/[0-9a-f]+/start", e[4]))
        st_ans = next(e for e in f if e[0] > st[0] and e[1] == st[1] and e[2] == "s>c")
        ops = [e for e in c if e[2] == "c>s"]
        start_op = next(e for e in ops if '"op":"start"' in e[4])
        start_ok = next(e for e in c if e[0] > start_op[0] and e[2] == "s>c" and '"started"' in e[4])
        exited = next(e for e in c if e[2] == "s>c" and "exited" in e[4])
        so = next(e for e in s if e[2] == "open"); sa = next(e for e in s if e[2] == "s>c")
        wait = next(e for e in f if e[2] == "s>c" and "StatusCode" in e[4])
        rows.append({
            "daemon: start request -> first agent op": (ops[0][0] - st[0]) / 1e6,
            "agent ops before start (set-clock, prepare...)": (start_op[0] - ops[0][0]) / 1e6,
            "agent start op round trip": (start_ok[0] - start_op[0]) / 1e6,
            "daemon: started -> 204 to CLI": (st_ans[0] - start_ok[0]) / 1e6,
            "stream dial: open -> agent's hello (helper+vsock+guest)": (sa[0] - so[0]) / 1e6,
            "start op sent -> exited event": (exited[0] - start_op[0]) / 1e6,
            "exited event -> wait answered to CLI": (wait[0] - exited[0]) / 1e6,
            "ops": len(ops), "set-clock sent": int(any('set-clock' in e[4] for e in ops)),
        })
    print(f"{label} {mode} (n={len(rows)})")
    for k in rows[0]:
        v = [x[k] for x in rows]
        print(f"  {k:58} median {statistics.median(v):6.1f}  worst {max(v):6.1f}")
