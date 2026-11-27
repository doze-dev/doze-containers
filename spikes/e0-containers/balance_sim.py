#!/usr/bin/env python3
"""Balance: for a warm window T, how much do you wait per day and how much memory do you hold?

Gaps are the real sleep->wake gaps from Doze's journals (idle_gaps.py). Wake costs come from the Kiri measurements:
  Kiri 0.2.2 today:  gap <= 5 s: 0.03 s; warm (VM up) with a longer gap: 0.30 s (the unexplained post-idle penalty); VM stopped: 0.65 s
  Target runtime:    warm: 0.04 s (no post-idle penalty, to be proven); VM stopped: 0.35 s (boot + first container, no penalty)
Memory held while warm: 280 MB (Kiri's measured idle footprint). The per-window figure sums per-service gaps, so it overstates the
machine's real warm time (overlapping services share one VM); "always" is 280 MB all day.
"""
import glob, os, json, datetime as dt, collections

def ts(s):
    s = s.replace("Z", "")
    if "." in s:
        a, f = s.split("."); s = a + "." + (f + "000000")[:6]
    return dt.datetime.fromisoformat(s)

gaps = []; first = last = None
for f in glob.glob(os.path.expanduser(os.environ.get("DOZE_JOURNALS", "~/.doze/projects/*/run/journal.jsonl"))):
    slept = {}
    for l in open(f):
        try: e = json.loads(l)
        except Exception: continue
        t = ts(e["time"]); first = min(first or t, t); last = max(last or t, t)
        k, i = e.get("kind"), e.get("instance")
        if k == "wake" and i in slept: gaps.append((t - slept.pop(i)).total_seconds())
        elif k == "sleep": slept[i] = t
days = (last - first).total_seconds() / 86400
N = len(gaps)
print(f"{N} returns over {days:.0f} days = {N / days:.0f}/day. Share of returns within 5 s of stopping: {100 * sum(1 for g in gaps if g <= 5) / N:.0f}%")
def kiri(g, T):
    if g <= 5: return 0.03
    return 0.30 if g <= T * 60 else 0.65
def target(g, T):
    return 0.04 if g <= T * 60 else 0.35
print()
print(f"{'warm window':>12} | {'Kiri today: wait/day, waits >0.3 s/day':>40} | {'target runtime: wait/day, waits >0.3 s/day':>44} | memory held (avg MB over the day)")
for T in (0, 1, 5, 15, 30, 60, 240, 1e9):
    row = []
    for fn in (kiri, target):
        ws = [fn(g, T) for g in gaps]
        row.append((sum(ws) / days, sum(1 for w in ws if w > 0.3) / days))
    avg_mb = 280.0 if T > 1e8 else min(280.0, (sum(min(g / 60, T) for g in gaps) / days) * 280 / 1440)
    print(f"{('always' if T > 1e8 else str(T) + ' min'):>12} | {row[0][0]:6.1f} s, {row[0][1]:5.1f} waits {'':>14} | {row[1][0]:6.1f} s, {row[1][1]:5.1f} waits {'':>18} | {avg_mb:6.0f}")
