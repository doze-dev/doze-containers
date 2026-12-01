#!/usr/bin/env python3
"""pullfloor.py [IMAGE] [WORKERS]: the link's floor for a pull: the layers of IMAGE (default
docker/library/postgres:16 on public.ecr.aws, linux/arm64 or amd64 as this machine is) fetched with WORKERS
connections (default 4), the largest first, bytes thrown away (no decompression, no disk). What an engine's pull
cannot beat from this machine at this moment; run it beside the engine's pull to tell the network from the
engine. Python's standard library only."""
import json, platform, sys, threading, time, urllib.request

repo, tag = (sys.argv[1] if len(sys.argv) > 1 else "docker/library/postgres:16").rsplit(":", 1)
workers = int(sys.argv[2]) if len(sys.argv) > 2 else 4
arch = {"aarch64": "arm64", "arm64": "arm64", "x86_64": "amd64"}[platform.machine()]
base = "https://public.ecr.aws/v2/" + repo
token = json.load(urllib.request.urlopen(f"https://public.ecr.aws/token/?scope=repository:{repo}:pull"))["token"]
H = {"Authorization": "Bearer " + token}
ACCEPT = ",".join(["application/vnd.oci.image.index.v1+json", "application/vnd.docker.distribution.manifest.list.v2+json",
                   "application/vnd.oci.image.manifest.v1+json", "application/vnd.docker.distribution.manifest.v2+json"])


def get(url, accept=None):
    req = urllib.request.Request(url, headers=dict(H, **({"Accept": accept} if accept else {})))
    return urllib.request.urlopen(req)


t0 = time.time()
top = json.load(get(f"{base}/manifests/{tag}", ACCEPT))
if "manifests" in top:
    entry = next(m for m in top["manifests"] if m.get("platform", {}).get("architecture") == arch
                 and m["platform"].get("os") == "linux")
    top = json.load(get(f"{base}/manifests/{entry['digest']}", ACCEPT))
resolved = time.time() - t0
layers = sorted(top["layers"], key=lambda l: -l["size"])
queue, lock, total = list(layers), threading.Lock(), [0]


def work():
    while True:
        with lock:
            if not queue:
                return
            layer = queue.pop(0)
        with get(f"{base}/blobs/{layer['digest']}") as r:
            while True:
                b = r.read(1 << 20)
                if not b:
                    break
                with lock:
                    total[0] += len(b)


threads = [threading.Thread(target=work) for _ in range(workers)]
[t.start() for t in threads]; [t.join() for t in threads]
took = time.time() - t0
print(f"{repo}:{tag} ({arch}): {len(layers)} layers, {total[0] / 1e6:.1f} MB, {workers} workers: "
      f"{took:.2f} s ({resolved:.2f} s to resolve), {total[0] / 1e6 / took:.1f} MB/s")
