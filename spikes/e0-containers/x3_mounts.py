#!/usr/bin/env python3
"""X3: a Node-style start-up storm (walk, read and require ~24,000 small files) on a bind mount, a named volume and the
container's own layer. This is the cost of starting something whose source tree is mounted from the Mac.

usage: x3_mounts.py SOCKET LABEL [RUNS]
"""
import json, os, shutil, sys, time
from lib import *

HERE = os.path.dirname(os.path.abspath(__file__))
TREE = os.path.join(HERE, "mnt-tree")
NPK = 3000

JS = r"""
const fs=require('fs'),path=require('path');
function walk(d,a){for(const e of fs.readdirSync(d,{withFileTypes:true})){const p=path.join(d,e.name);if(e.isDirectory())walk(p,a);else a.push(p)}}
let t=process.hrtime.bigint();const files=[];walk(process.argv[1],files);const tw=Number(process.hrtime.bigint()-t)/1e6;
t=process.hrtime.bigint();let n=0;for(const f of files){n+=fs.readFileSync(f).length}const tr=Number(process.hrtime.bigint()-t)/1e6;
t=process.hrtime.bigint();let m=0;for(const f of files){if(f.endsWith('/index.js')){require(f);m++}}const tq=Number(process.hrtime.bigint()-t)/1e6;
console.log(JSON.stringify({files:files.length,bytes:n,walk_ms:Math.round(tw),read_ms:Math.round(tr),require_ms:Math.round(tq),modules:m}))
"""


def make_tree():
    if os.path.isdir(TREE) and len(os.listdir(TREE)) >= NPK:
        return
    shutil.rmtree(TREE, ignore_errors=True)
    for i in range(NPK):
        d = os.path.join(TREE, f"pkg{i:04d}")
        os.makedirs(os.path.join(d, "lib"))
        os.makedirs(os.path.join(d, "test"))
        open(os.path.join(d, "index.js"), "w").write(f"module.exports = {i};\n" + "// filler " * 40)
        open(os.path.join(d, "package.json"), "w").write(json.dumps({"name": f"pkg{i}", "version": "1.0.0", "main": "index.js"}) + "\n" * 20)
        for f in ("lib/a.js", "lib/b.js", "test/t.js", "README.md", "LICENSE"):
            open(os.path.join(d, f), "w").write(("x" * 60 + "\n") * 40)


def main():
    sock, label = sys.argv[1], sys.argv[2]
    runs = int(sys.argv[3]) if len(sys.argv) > 3 else 3
    make_tree()
    nfiles = sum(len(f) for _, _, f in os.walk(TREE))
    print(f"[{label}] tree: {nfiles} files, {sum(os.path.getsize(os.path.join(r, f)) for r, _, fs_ in os.walk(TREE) for f in fs_) / 1e6:.0f} MB", flush=True)
    cleanup(sock)
    pull(sock, "node:22-alpine")
    vol = "doze-xp-vol"
    try:
        api(sock, "DELETE", "/volumes/" + vol)
    except RuntimeError:
        pass
    api(sock, "POST", "/volumes/create", {"Name": vol, "Labels": {LABEL: "1"}})
    cid = create(sock, "doze-xp-mnt", "node:22-alpine", cmd=["sleep", "3600"], binds=[f"{TREE}:/w:ro", f"{vol}:/v"])
    start(sock, cid)
    out = {"label": label, "files": nfiles, "cases": {}}
    t = time.perf_counter()
    exec_text(sock, cid, ["sh", "-c", "cp -a /w/. /v/"])
    out["copy_bind_to_volume_s"] = time.perf_counter() - t
    print(f"[{label}] copy bind -> volume: {out['copy_bind_to_volume_s']:.2f} s", flush=True)
    t = time.perf_counter()
    exec_text(sock, cid, ["sh", "-c", "mkdir -p /tmp/l && cp -a /v/. /tmp/l/"])
    out["copy_volume_to_layer_s"] = time.perf_counter() - t
    print(f"[{label}] copy volume -> container layer: {out['copy_volume_to_layer_s']:.2f} s", flush=True)
    for where, path in (("bind mount", "/w"), ("named volume", "/v"), ("container layer", "/tmp/l")):
        rs = []
        for _ in range(runs):
            o, e = exec_text(sock, cid, ["node", "-e", JS, path])
            try:
                rs.append(json.loads(o.strip().splitlines()[-1]))
            except Exception:
                print("bad output", o[:200], e[:200])
        out["cases"][where] = rs
        for r in rs:
            print(f"[{label}] {where:16s} walk {r['walk_ms']:6d} ms  read {r['read_ms']:6d} ms  require({r['modules']}) {r['require_ms']:6d} ms", flush=True)
    rm(sock, cid, vols=False)
    try:
        api(sock, "DELETE", "/volumes/" + vol)
    except RuntimeError:
        pass
    save(f"x3_{label}", out)


main()
