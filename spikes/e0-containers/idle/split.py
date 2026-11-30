"""split.py LABEL LOG [LOG...] [--mode warm|idle12] [--full]: each run of LABEL (work/runs.jsonl) as a timeline cut
from tsproxy logs, in ms from the moment the docker CLI was launched.

Per log, per connection: when it opened, each chunk each way (first bytes shown), when it ended. Then a one-line
split per run: CLI launch to first connection, then for each HTTP request the time to its first answer byte, and
the time from the last byte to the CLI's exit.
"""
import json, os, re, statistics, sys

args = [a for a in sys.argv[1:] if not a.startswith("--")]
flags = [a for a in sys.argv[1:] if a.startswith("--")]
label, logs = args[0], args[1:]
mode = next((f.split("=", 1)[1] for f in flags if f.startswith("--mode=")), None)
full = "--full" in flags
W = os.environ["WORK"]
runs = [json.loads(l) for l in open(os.path.join(W, "runs.jsonl")) if json.loads(l)["label"] == label]
if mode:
    runs = [r for r in runs if r["mode"] == mode]


def load(path):
    out = []
    for line in open(path):
        p = line.rstrip("\n").split(" ", 4)
        if len(p) >= 4:
            out.append((int(p[0]), p[1], p[2], int(p[3]), p[4] if len(p) > 4 else ""))
    return out


events = {os.path.basename(p): load(p) for p in logs}


def short(data):
    s = data
    m = re.match(r"b'([A-Z]+ [^ ]+) HTTP", s)
    if m:
        return re.sub(r"/v1\.\d+", "", m.group(1))[:60]
    m = re.match(r"b'HTTP/1.1 (\d+)", s)
    if m:
        return m.group(1)
    m = re.search(r'"op":"([a-z-]+)"', s) or re.search(r'"(ok|err|event|exited|end|hello|ready)"', s)
    return (m.group(1) if m else s[2:40])


splits = []
for r in runs:
    t0, t1 = r["t0"], r["t1"]
    ms = lambda t: (t - t0) / 1e6
    print(f"--- {r['mode']} {r['ms']} ms (load {r['load1']})")
    row = {"total": r["ms"]}
    for name, ev in events.items():
        sel = [e for e in ev if t0 <= e[0] <= t1 + 2e6]
        if not sel:
            continue
        conns = {}
        for e in sel:
            conns.setdefault(e[1], []).append(e)
        first_open = min(e[0] for e in sel)
        if "front" in name:
            row["cli launch"] = round(ms(first_open), 1)
            row["after last byte"] = round((t1 - max(e[0] for e in sel)) / 1e6, 1)
            row["engine: first connect to last byte"] = round((max(e[0] for e in sel) - first_open) / 1e6, 1)
            create = [e for e in sel if e[2] == "c>s" and "/containers/create" in e[4]]
            starts = [e for e in sel if e[2] == "c>s" and re.search(r"/containers/[0-9a-f]+/start", e[4])]
            if create:
                row["engine: create request to its answer"] = round((next(e[0] for e in sel if e[0] > create[0][0] and e[2] == "s>c" and e[1] == create[0][1]) - create[0][0]) / 1e6, 1)
            if starts:
                st = starts[0]
                row["engine: start request to its 204"] = round((next(e[0] for e in sel if e[0] > st[0] and e[2] == "s>c" and e[1] == st[1]) - st[0]) / 1e6, 1)
                row["engine: start request to wait's answer"] = round((max(e[0] for e in sel if e[2] == "s>c" and b"StatusCode" in e[4].encode()) - st[0]) / 1e6, 1) if any("StatusCode" in e[4] for e in sel) else None
        for cid, es in conns.items():
            req = next((e for e in es if e[2] == "c>s"), None)
            ans = next((e for e in es if e[2] == "s>c"), None)
            what = short(req[4]) if req else "?"
            if "front" in name and req and ans:
                key = what.split("?")[0]
                key = re.sub(r"/containers/[0-9a-f]{12,}", "/containers/X", key)
                row.setdefault(key, round((ans[0] - req[0]) / 1e6, 1))
            if full or "front" in name:
                line = " ".join(f"{e[2]}{'' if e[2] in ('open','up','close','cend','send') else ':' + short(e[4])}@{ms(e[0]):.1f}" for e in es[:14])
                print(f"  [{name} {cid}] {line}{' ...' if len(es) > 14 else ''}")
            else:
                # agent connections: each request and its first answer
                pend = {}
                for e in es:
                    if e[2] == "c>s":
                        for m in re.finditer(r'"id":(\d+),"op":"([a-z-]+)"', e[4]):
                            pend[m.group(1)] = (m.group(2), e[0])
                    elif e[2] == "s>c":
                        for m in re.finditer(r'"id":(\d+)', e[4]):
                            if m.group(1) in pend:
                                op, t = pend.pop(m.group(1))
                                print(f"  [{name} {cid}] {op} sent @{ms(t):.1f} answered in {(e[0]-t)/1e6:.1f} ms")
                                row[f"agent {op}"] = round((e[0] - t) / 1e6, 1)
                        if '"exited"' in e[4] or "exited" in e[4]:
                            print(f"  [{name} {cid}] exited-event @{ms(e[0]):.1f}")
                if not any(e[2] == "c>s" and '"op"' in e[4] for e in es):
                    print(f"  [{name} {cid}] " + " ".join(f"{e[2]}@{ms(e[0]):.1f}" for e in es[:10]))
    splits.append(row)
    print("  split:", row)

if splits:
    keys = []
    for s in splits:
        for k in s:
            if k not in keys:
                keys.append(k)
    print(f"\nmedians over {len(splits)} runs of {label} {mode or ''}:")
    for k in keys:
        v = [s[k] for s in splits if k in s]
        print(f"  {k:40} median {statistics.median(v):7.1f}  worst {max(v):7.1f}  n={len(v)}")
