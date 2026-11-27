import sys, time
from lib import *
sock=sys.argv[1]; label=sys.argv[2]; idle=float(sys.argv[3]); n=int(sys.argv[4])
cleanup(sock); pull(sock,'valkey/valkey:9-alpine')
cid=create(sock,'doze-xp-valkey','valkey/valkey:9-alpine',ports={6379:16379}); start(sock,cid); wait_ready(probe_valkey,16379)
xs=[]
for _ in range(n):
    stop(sock,cid,t=1); time.sleep(idle)
    t=time.perf_counter(); start(sock,cid); wait_ready(probe_valkey,16379); xs.append((time.perf_counter()-t)*1000)
print(f"[{label}] valkey first answer after {idle:.0f} s idle: "+", ".join(f"{x:.0f}" for x in xs)+" ms",flush=True)
rm(sock,cid,vols=True); cleanup(sock)
