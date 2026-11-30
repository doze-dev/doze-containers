"""afterpg.py: the VM's footprint 0, 15, 30, 60 and 120 s after a postgres:16 that loaded 300,000 rows is removed,
and whether the VM is awake (h2h section 3's case). Run with env.sh sourced, the daemon at nice 0."""
import json, os, subprocess, time
env = os.environ; sh = lambda *a: subprocess.run(list(a), capture_output=True, text=True)
PG = "public.ecr.aws/docker/library/postgres:16"
def status():
    e = json.loads(sh(env["DZC"], "engine", "status").stdout)["engine"]; return e["vm"], e["footprint_bytes"] >> 20
print(sh("uptime").stdout.strip(), flush=True)
sh("docker", "rm", "-f", "doze-engine-pg")
sh("docker", "run", "-d", "--name", "doze-engine-pg", "-e", "POSTGRES_PASSWORD=x", PG)
for _ in range(60):
    if sh("docker", "exec", "doze-engine-pg", "pg_isready", "-U", "postgres").returncode == 0: break
    time.sleep(1)
sh("docker", "exec", "doze-engine-pg", "psql", "-U", "postgres", "-c", "create table t as select g, md5(g::text) from generate_series(1,300000) g; select count(*) from t;")
print("with postgres loaded:", status(), flush=True)
sh("docker", "rm", "-f", "-v", "doze-engine-pg"); t0 = time.time()
for at in (0, 15, 30, 60, 120):
    time.sleep(max(0, t0 + at - time.time()))
    print(f"{at:3} s after removal: vm {status()[0]}, footprint {status()[1]} MB", flush=True)
print(sh("uptime").stdout.strip(), flush=True)
