#!/usr/bin/env python3
"""S2: turn the proxy log into the endpoint matrix. usage: analyze.py api.jsonl steps.log OUT.md"""
import collections, json, re, sys

recs = [json.loads(l) for l in open(sys.argv[1]) if l.strip()]
recs = [r for r in recs if "method" in r]
steps = []
for l in open(sys.argv[2]):
    p = l.split()
    if len(p) == 2:
        steps.append((float(p[1]), p[0]))
steps.sort()


def step_of(t):
    cur = "before"
    for ts, n in steps:
        if t >= ts:
            cur = n
        else:
            break
    return cur


CVERBS = {"json", "create", "prune"}
def norm(path):
    ver = ""
    m = re.match(r"^/v(\d+\.\d+)(/.*)?$", path)
    if m:
        ver, path = m.group(1), m.group(2) or "/"
    segs = [s for s in path.split("/") if s]
    if not segs:
        return ver, "/"
    k = segs[0]
    if k == "containers" and len(segs) >= 2:
        if segs[1] in CVERBS:
            return ver, "/containers/" + segs[1]
        return ver, "/containers/{id}" + ("/" + "/".join(segs[2:]) if len(segs) > 2 else "")
    if k == "exec" and len(segs) >= 2:
        return ver, "/exec/{id}" + ("/" + "/".join(segs[2:]) if len(segs) > 2 else "")
    if k == "images":
        if len(segs) >= 2 and segs[1] in ("json", "create", "search", "prune", "load", "get"):
            return ver, "/images/" + segs[1]
        verb = segs[-1] if segs[-1] in ("json", "history", "push", "tag", "get") else ""
        return ver, "/images/{name}" + ("/" + verb if verb else "")
    if k == "volumes" and len(segs) >= 2:
        if segs[1] in ("create", "prune"):
            return ver, "/volumes/" + segs[1]
        return ver, "/volumes/{name}"
    if k == "networks" and len(segs) >= 2:
        if segs[1] in ("create", "prune"):
            return ver, "/networks/" + segs[1]
        return ver, "/networks/{id}" + ("/" + "/".join(segs[2:]) if len(segs) > 2 else "")
    if k == "distribution":
        return ver, "/distribution/{name}/json"
    return ver, "/" + "/".join(segs)


def client(r):
    ua = r.get("req", {}).get("user-agent", "")
    if "buildx" in ua.lower(): return "buildx"
    if "compose" in ua.lower(): return "compose"
    if "testcontainers" in ua.lower() or "tc-" in ua.lower() or "docker-py" in ua.lower() or "python" in ua.lower(): return "python-sdk"
    if ua.startswith("Docker-Client"): return "docker-cli"
    return ua.split("/")[0] or "?"


agg = collections.OrderedDict()
vers = collections.Counter()
for r in recs:
    ver, p = norm(r["path"])
    vers[ver or "(none)"] += 1
    key = (r["method"], p)
    a = agg.setdefault(key, {"n": 0, "steps": collections.OrderedDict(), "clients": collections.Counter(), "q": collections.Counter(), "hijack": 0, "reqbody": collections.Counter(),
                             "stream": 0, "status": collections.Counter(), "hdr": collections.Counter(), "ct": collections.Counter(), "ms": []})
    a["n"] += 1
    a["steps"][step_of(r["t"])] = 1
    a["clients"][client(r)] += 1
    for kv in (r.get("query") or "").split("&"):
        if kv:
            a["q"][kv.split("=")[0]] += 1
    a["hijack"] += 1 if r.get("hijack") else 0
    a["reqbody"][r.get("req_body", "none") if r.get("req_body") in ("none", "chunked") else "sized"] += 1
    st = (r.get("status") or "").split(" ")[0]
    if not re.fullmatch(r"\d{3}", st):
        st = ""
    hdrs = r.get("resp", {})
    is_stream = ("chunked" in hdrs.get("transfer-encoding", "").lower()) or ("content-length" not in hdrs and st == "200" and r["method"] != "HEAD")
    a["stream"] += 1 if is_stream else 0
    sc = (r.get("status") or "?").split(" ")[0]
    a["status"][sc if re.fullmatch(r"\d{3}", sc) else "(misparsed)"] += 1
    for h in ("x-registry-auth", "x-registry-config", "upgrade", "expect"):
        if h in r.get("req", {}):
            a["hdr"][h + ("=" + r["req"][h] if h == "upgrade" else "")] += 1
    ct = r.get("resp", {}).get("content-type")
    if ct:
        a["ct"][ct.split(";")[0]] += 1
    if "ms_to_headers" in r:
        a["ms"].append(r["ms_to_headers"])

out = ["# S2: Docker Engine API traffic of the real clients\n",
       f"{len(recs)} requests, {len(agg)} distinct endpoints, API versions requested: " + ", ".join(f"{v} ({n})" for v, n in vers.most_common()) + "\n",
       "Clients driven through a logging proxy in front of a real Docker engine (server 29.5.2, API 1.54): docker CLI 29.7.1, Compose 5.4.0, buildx 0.39.1"
       + (", Testcontainers for Python" if any(client(r) == "python-sdk" for r in recs) else "") + ".\n",
       "| Method | Endpoint | Calls | Steps that use it | Clients | Query parameters seen | Body in | Streams out | Hijack | Status | Notes |", "|---|---|---|---|---|---|---|---|---|---|---|"]
for (m, p), a in sorted(agg.items(), key=lambda kv: (kv[0][1], kv[0][0])):
    qs = ", ".join(f"{k}" for k, _ in a["q"].most_common(8))
    notes = []
    if a["hdr"]: notes += [h for h in a["hdr"]]
    if a["ct"]: notes += [c for c in a["ct"] if c not in ("application/json", "text/plain")]
    out.append(f"| {m} | `{p}` | {a['n']} | {', '.join(list(a['steps'])[:4])}{'…' if len(a['steps']) > 4 else ''} | {', '.join(a['clients'])} | {qs} | "
               f"{'/'.join(a['reqbody'])} | {a['stream'] or ''} | {a['hijack'] or ''} | {'/'.join(a['status'])} | {', '.join(notes)} |")
open(sys.argv[3], "w").write("\n".join(out) + "\n")
print(len(recs), "requests;", len(agg), "endpoints")


# ---- part 2: what clients put in their create requests
bodies = collections.OrderedDict()
for r in recs:
    b = r.get("body")
    if not isinstance(b, dict):
        continue
    ver, p = norm(r["path"])
    if not any(x in p for x in ("create", "/commit")) and "/update" not in p and "/exec/" not in p:
        continue
    key = (r["method"], p, client(r))
    e = bodies.setdefault(key, {"n": 0, "top": collections.Counter(), "host": collections.Counter(), "conf": collections.Counter(), "mounts": collections.Counter()})
    e["n"] += 1
    for k in b:
        e["top"][k] += 1
    for k, v in (b.get("HostConfig") or {}).items():
        if v not in (None, "", [], {}, 0, False):
            e["host"][k] += 1
    for k, v in (b.get("Config") or {}).items():
        if v not in (None, "", [], {}):
            e["conf"][k] += 1
    for k, v in b.items():
        if k not in ("HostConfig", "NetworkingConfig", "Config") and v not in (None, "", [], {}, False, 0):
            e["conf"][k] += 1
    for m in (b.get("HostConfig") or {}).get("Binds") or []:
        e["mounts"]["bind " + m.split(":")[0][:40]] += 1
    for m in (b.get("HostConfig") or {}).get("Mounts") or []:
        e["mounts"][f"{m.get('Type')} {str(m.get('Source', ''))[:40]}"] += 1
out2 = ["\n## Fields clients send in create-style requests\n", "Only non-empty fields. `n` is how many requests were seen.\n",
        "| Request | Client | n | Top-level and Config fields | HostConfig fields | Mount sources |", "|---|---|---|---|---|---|"]
for (m, p, c), e in sorted(bodies.items(), key=lambda kv: (kv[0][1], kv[0][2])):
    out2.append(f"| {m} `{p}` | {c} | {e['n']} | {', '.join(k for k, _ in e['conf'].most_common(30))} | {', '.join(k for k, _ in e['host'].most_common(40))} | {'; '.join(e['mounts'])} |")
open(sys.argv[3], "a").write("\n".join(out2) + "\n")
print(len(bodies), "create-style endpoint/client combinations with bodies")
