#!/usr/bin/env python3
"""Real sleep-to-next-wake gaps from Doze's own journals (~/.doze/projects/*/run/journal.jsonl).

For each service, the time from a `sleep` event to its next `wake` event is how long an engine hosting it would have sat idle if it
were the only thing running (a conservative proxy: with several services the engine's idle gap is the overlap, never shorter).
For a warm window T (the VM stays up at its idle floor for T after the last container stops) we count how many returns still find it
warm, and how much warm time the window costs.
"""
import glob, os, json, datetime as dt, collections

def ts(s):
    s = s.replace("Z", "")
    if "." in s:
        a, f = s.split(".")
        s = a + "." + (f + "000000")[:6]
    return dt.datetime.fromisoformat(s)

gaps, awake, causes, per = [], [], collections.Counter(), collections.defaultdict(list)
first = last = None
for f in glob.glob(os.path.expanduser(os.environ.get("DOZE_JOURNALS", "~/.doze/projects/*/run/journal.jsonl"))):
    slept, woke = {}, {}
    proj = f.split("/")[-3].split("-")[0]
    for l in open(f):
        try:
            e = json.loads(l)
        except Exception:
            continue
        t = ts(e["time"]); first = min(first or t, t); last = max(last or t, t)
        k, i = e.get("kind"), e.get("instance")
        if k == "wake":
            causes[(e.get("cause") or {}).get("kind")] += 1
            if i in slept:
                g = (t - slept.pop(i)).total_seconds()
                gaps.append(g); per[proj + "/" + i].append(g)
            woke[i] = t
        elif k == "sleep":
            if i in woke:
                awake.append((t - woke.pop(i)).total_seconds())
            slept[i] = t
span_days = (last - first).total_seconds() / 86400
mins = sorted(g / 60 for g in gaps)
q = lambda xs, p: xs[min(len(xs) - 1, int(p * (len(xs) - 1)))]
print(f"journals cover {span_days:.0f} days; {len(gaps)} sleep->wake gaps; wake causes {dict(causes)}")
print(f"gap (minutes): p10 {q(mins, .1):.2f}  p25 {q(mins, .25):.2f}  p50 {q(mins, .5):.2f}  p75 {q(mins, .75):.1f}  p90 {q(mins, .9):.0f}  p99 {q(mins, .99):.0f}")
am = sorted(a / 60 for a in awake)
print(f"awake spells (minutes): n {len(am)}  p25 {q(am, .25):.1f}  p50 {q(am, .5):.1f}  p75 {q(am, .75):.1f}  p90 {q(am, .9):.1f}")
print()
print("warm window T | returns that find it warm | cold returns (per day) | warm minutes held per day")
for T in (0, 1, 2, 5, 10, 15, 20, 30, 45, 60, 120, 240, 1e9):
    warm = sum(1 for g in mins if g <= T)
    held = sum(min(g, T) for g in mins) if T < 1e8 else sum(mins)
    cold = len(mins) - warm
    print(f"{('inf' if T > 1e8 else str(T)):>13} | {warm:5d} of {len(mins)} ({100 * warm / len(mins):3.0f}%) | {cold:4d} ({cold / span_days:4.1f}/day) | {held / span_days:9.0f}")
