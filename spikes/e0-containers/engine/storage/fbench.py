#!/usr/bin/env python3
"""A faithful copy of the h2h's section 5 (sections.py s5_files): the same node ops (FILES_JS read from
sections.py itself), the same fixtures, the same order and n. Usage:
  fbench.py DOCKER_HOST OUT.json [rows...]   rows: bind volume layer git big (default: all)
Waits for a 1-min load under 4 before each row."""
import json, os, re, statistics, subprocess, sys, time

H2H = os.path.join(os.path.dirname(os.path.abspath(__file__)), "../../h2h")
src = open(os.path.join(H2H, "sections.py")).read()
FILES_JS = re.search(r'FILES_JS = r"""(.*?)"""', src, re.S).group(1)
R = "public.ecr.aws/docker/library"
NODE, GIT = f"{R}/node:22-alpine", f"{R}/buildpack-deps:bookworm-scm"
BASE = os.environ.get("FB_FIXTURES", os.path.expanduser("~/.doze-engine-dev/storage-fixtures"))
N = int(os.environ.get("FB_N", "10"))
NPK = 2500
host, out = sys.argv[1], sys.argv[2]
want = set(sys.argv[3:]) or {"bind", "volume", "layer", "git", "big"}
env = dict(os.environ, DOCKER_HOST=host)


def d(*a, t=1800):
    p = subprocess.run(["docker", *a], env=env, capture_output=True, text=True, timeout=t)
    return p.returncode, p.stdout, p.stderr


def load_ok():
    for _ in range(120):
        l = float(subprocess.run(["sysctl", "-n", "vm.loadavg"], capture_output=True, text=True).stdout.split()[1])
        if l < 4:
            return l
        time.sleep(5)
    return l


def stats(xs, better="lower", unit="ms"):
    xs = [x for x in xs if x is not None]
    s = sorted(xs)
    if not s:
        return {"n": 0}
    med = statistics.median(s)
    mad = statistics.median([abs(x - med) for x in s])
    return {"n": len(s), "median": round(med, 3), "mad": round(mad, 3), "unit": unit, "better": better,
            "runs": [round(x, 3) for x in xs]}


def fixtures():
    tree, repo = os.path.join(BASE, "tree"), os.path.join(BASE, "repo")
    if not os.path.exists(os.path.join(tree, ".done")):
        for i in range(NPK):
            dd = os.path.join(tree, "node_modules", f"pkg{i:04d}")
            os.makedirs(os.path.join(dd, "lib"), exist_ok=True); os.makedirs(os.path.join(dd, "test"), exist_ok=True)
            open(os.path.join(dd, "index.js"), "w").write(f"module.exports = {i};\n" + "// filler " * 40)
            open(os.path.join(dd, "package.json"), "w").write(json.dumps({"name": f"pkg{i}", "version": "1.0.0"}) + "\n" * 20)
            for f in ("lib/a.js", "lib/b.js", "lib/c.js", "test/t.js", "README.md", "LICENSE"):
                open(os.path.join(dd, f), "w").write(("x" * 60 + "\n") * 40)
        open(os.path.join(tree, ".done"), "w").write("")
    if not os.path.exists(os.path.join(repo, ".git", "h2h-done")):
        for i in range(1500):
            dd = os.path.join(repo, f"src{i // 100:02d}", f"mod{i:04d}"); os.makedirs(dd, exist_ok=True)
            for j in range(10):
                open(os.path.join(dd, f"f{j}.txt"), "w").write(f"{i} {j}\n" * 30)
        g = lambda *a: subprocess.run(["git", "-C", repo, *a], capture_output=True, check=True)
        g("init", "-q"); g("add", "-A"); g("-c", "user.name=h2h", "-c", "user.email=h2h@localhost", "commit", "-qm", "fixture")
        open(os.path.join(repo, ".git", "h2h-done"), "w").write("")
    os.makedirs(os.path.join(BASE, "scratch"), exist_ok=True)


fixtures()
r = {}
d("rm", "-f", "fb-files", "fb-git"); d("volume", "rm", "-f", "fb-files")
d("volume", "create", "fb-files")
rc, o, e = d("run", "-d", "--name", "fb-files", "-v", f"{BASE}:/b", "-v", "fb-files:/v", NODE, "sleep", "36000")
assert rc == 0, e
ex = lambda *c: d("exec", "fb-files", *c)
t = time.perf_counter(); ex("sh", "-c", "rm -rf /v/tree && cp -a /b/tree /v/tree")
r["copy 20,000 files bind -> volume (once)"] = round((time.perf_counter() - t) * 1000, 1)
ex("sh", "-c", "rm -rf /l && mkdir -p /l && cp -a /v/tree /l/tree")
js = lambda *a: ex("node", "-e", FILES_JS, *a)


def val(key, *a):
    rc, o, e = js(*a)
    try:
        return json.loads(o.strip().splitlines()[-1])[key]
    except Exception:
        print("fail", a, (e or o)[-200:], file=sys.stderr); return None


places = [("bind mount", "/b", "bind"), ("named volume", "/v", "volume"), ("container layer", "/l", "layer")]
for where, root, key in places:
    if key not in want:
        continue
    load_ok()
    parsed = []
    for _ in range(N):
        rc, o, e = js("walkread", root + "/tree")
        try:
            parsed.append(json.loads(o.strip().splitlines()[-1]))
        except Exception:
            parsed.append(None)
    r[f"{where}: stat walk of 20,000 files"] = stats([x["walk_ms"] if x else None for x in parsed])
    r[f"{where}: read 20,000 files"] = stats([x["read_ms"] if x else None for x in parsed])
    scratch = root + ("/scratch" if root == "/b" else "")
    load_ok()
    r[f"{where}: write 5,000 small files"] = stats([val("write_ms", "write", scratch, "5000") for _ in range(N)])
    if "big" in want:
        load_ok()
        w, rd = [], []
        for _ in range(N):
            a = val("seqw_ms", "seqw", scratch, "1024"); b = val("seqr_ms", "seqr", scratch)
            w.append(1024 / (a / 1000) if a else None); rd.append(1024 / (b / 1000) if b else None)
        r[f"{where}: 1024 MiB sequential write (fsync)"] = stats(w, "higher", "MiB/s")
        r[f"{where}: 1024 MiB sequential read (just written: may be cached)"] = stats(rd, "higher", "MiB/s")
    print(json.dumps({k: v.get("median") if isinstance(v, dict) else v for k, v in r.items() if k.startswith(where)}), flush=True)
d("rm", "-f", "fb-files")
if "git" in want:
    rc, o, e = d("run", "-d", "--name", "fb-git", "-v", f"{BASE}:/b", "-v", "fb-files:/v", GIT, "sleep", "36000")
    assert rc == 0, e
    gx = lambda *c: d("exec", "fb-git", *c)
    gx("sh", "-c", "rm -rf /v/repo && cp -a /b/repo /v/repo && rm -rf /l && mkdir -p /l && cp -a /b/repo /l/repo")
    for where, root, key in places:
        load_ok()
        xs = []
        for _ in range(N):
            rc, o, e = gx("bash", "-c", f"cd {root}/repo && a=$(date +%s%N); git -c safe.directory='*' status --porcelain >/dev/null; b=$(date +%s%N); echo $(( (b-a)/1000 ))")
            try:
                xs.append(int(o.strip().splitlines()[-1]) / 1000)
            except Exception:
                xs.append(None)
        r[f"{where}: git status, 15,000 files"] = stats(xs)
    d("rm", "-f", "fb-git")
d("volume", "rm", "-f", "fb-files")
json.dump(r, open(out, "w"), indent=1)
for k, v in r.items():
    print(f"{k:70s} {v.get('median') if isinstance(v, dict) else v}")
