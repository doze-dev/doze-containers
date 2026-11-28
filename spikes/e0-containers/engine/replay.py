#!/usr/bin/env python3
"""replay.py: the 423 requests real clients sent in S2 (crates/doze-dockerapi/tests/fixtures/s2-requests.jsonl),
replayed against our socket as raw HTTP where a request stands by itself: every HEAD and every GET (pings, version,
info, lists, df, inspects of things by name). For each, the status is checked against the statuses the S2 matrix
(docs/port/containers/spikes/s2-api-matrix.md) recorded for that endpoint on Moby, and the headers every answer must
carry are checked. A GET that names a container or image of the S2 run cannot find it here: for those the status
must be one the matrix recorded or a 404 with Docker's error body. Requests that change state (POST, PUT, DELETE)
and streams that never end (events without `until`, attach, logs?follow) are counted and not sent: the battery and
the differential harness send their like for real. All GETs and HEADs go down ONE connection, which is the
keep-alive test. The daemon must be running."""
import json, os, re, socket, subprocess, sys, collections

here = os.path.dirname(os.path.abspath(__file__)); repo = os.path.abspath(here + "/../../..")
run = subprocess.run(["bash", "-c", f"source {here}/env.sh && echo $DOZE_CONTAINERS_RUN"], capture_output=True, text=True).stdout.strip()
rows = [json.loads(l) for l in open(repo + "/crates/doze-dockerapi/tests/fixtures/s2-requests.jsonl")]
matrix = {}
for line in open(repo + "/docs/port/containers/spikes/s2-api-matrix.md"):
    cells = [c.strip() for c in line.split("|")]
    if len(cells) > 10 and cells[1] in ("GET", "HEAD", "POST", "PUT", "DELETE"):
        pattern = re.sub(r"\{[^}]+\}", "[^/]+(?:/[^/]+)*?", cells[2].strip("`"))
        matrix[(cells[1], cells[2].strip("`"))] = (re.compile("^" + pattern + "$"), set(re.findall(r"\b[1-5]\d\d\b", cells[10])))

def recorded(method, path):
    for (m, _), (pattern, statuses) in matrix.items():
        if m == method and pattern.match(path):
            return statuses
    return None

sock = socket.socket(socket.AF_UNIX); sock.connect(run + "/docker.sock"); reader = sock.makefile("rb")
def send(method, target):
    sock.sendall(f"{method} {target} HTTP/1.1\r\nHost: docker\r\nUser-Agent: replay\r\n\r\n".encode())
    status = int(reader.readline().split()[1]); headers = {}
    while (line := reader.readline().strip()):
        k, _, v = line.decode().partition(":"); headers[k.lower()] = v.strip()
    body = b""
    if method != "HEAD":
        if headers.get("transfer-encoding") == "chunked":
            while (size := int(reader.readline().strip() or b"0", 16)):
                body += reader.read(size); reader.readline()
            reader.readline()
        else:
            body = reader.read(int(headers.get("content-length", 0)))
    return status, headers, body

counts = collections.Counter(); problems = []
for row in rows:
    method, target = row["method"], row["target"]
    path = re.sub(r"^/v1\.\d+", "", target.split("?")[0])
    if method not in ("GET", "HEAD"):
        counts["not sent: changes state"] += 1; continue
    if path == "/events" and "until" not in target or "follow=1" in target or path.endswith("/stats") and "stream=0" not in target and "one-shot" not in target or path.endswith(("/export", "/get")) or "/archive" in path:
        counts["not sent: a stream without an end, or a tarball"] += 1; continue
    status, headers, body = send(method, target)
    want = recorded(method, path)
    named = bool(re.search(r"/(containers|images|volumes|networks|exec)/[^/]+", path)) and not path.endswith(("/json",)) or bool(re.match(r"^/(containers|images|volumes|networks|exec)/(?!json$)[^/]+", path))
    for name in ("api-version", "server", "ostype", "docker-experimental"):
        if name not in headers: problems.append(f"{method} {target}: no {name} header")
    if method != "HEAD" and status == 200 and "content-type" not in headers: problems.append(f"{method} {target}: 200 without Content-Type")
    if want and str(status) in want:
        counts["status as Moby's in S2"] += 1
    elif named and status == 404 and b'"message"' in body:
        counts["404 with Docker's error body (the thing S2 named is not here)"] += 1
    elif status == 501 and b"does not do" in body:
        counts["501, truthfully"] += 1
    elif want is None and status in (200, 404):
        counts[f"no status in the matrix for this endpoint; ours {status}"] += 1
    else:
        counts["UNEXPECTED"] += 1; problems.append(f"{method} {target}: {status}, the matrix has {sorted(want) if want else 'nothing'}: {body[:120]!r}")
print(f"{len(rows)} captured requests, {sum(v for k, v in counts.items() if not k.startswith('not sent'))} sent on one connection")
for k, v in sorted(counts.items(), key=lambda kv: -kv[1]): print(f"  {v:4}  {k}")
for p in problems[:20]: print("  !", p)
print("REPLAY:", "ok" if not problems else f"{len(problems)} problems")
