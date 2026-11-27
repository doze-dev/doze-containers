import sys, time
from lib import *
sock=sys.argv[1]; idle=float(sys.argv[2]); n=int(sys.argv[3])
cleanup(sock); pull(sock,'valkey/valkey:9-alpine'); pull(sock,'alpine:latest')
h=create(sock,'doze-xp-cpu','alpine:latest',cmd=['sleep','7200']); start(sock,h)
exec_text(sock,h,['sh','-c','apk add --no-cache python3 >/dev/null 2>&1'],timeout=200)
exec_text(sock,h,['sh','-c',"cat > /tmp/c.py <<'EOF'\nimport time\nt=time.perf_counter(); s=0\nfor i in range(300000): s+=i\nprint(round((time.perf_counter()-t)*1000,1))\nEOF"])
def cpu(): return float(exec_text(sock,h,['python3','/tmp/c.py'])[0].strip())
print("hot cpu loop:", [cpu() for _ in range(4)], "ms (guest clock)", flush=True)
cid=create(sock,'doze-xp-valkey','valkey/valkey:9-alpine',ports={6379:16379}); start(sock,cid); wait_ready(probe_valkey,16379)
rows=[]
for _ in range(n):
    stop(sock,cid,t=1); time.sleep(idle)
    c=cpu()                                   # first thing after idle: how fast does the guest CPU run
    t=time.perf_counter(); start(sock,cid); wait_ready(probe_valkey,16379); v=(time.perf_counter()-t)*1000
    rows.append((c,v)); print(f"idle {idle:.0f} s: guest cpu loop {c:5.1f} ms -> valkey first answer {v:5.0f} ms",flush=True)
rm(sock,cid,vols=True); rm(sock,h,vols=True); cleanup(sock)
