import sys
sys.path.insert(0,'.')
from lib import *
import os
sock=os.environ.get('DOZE_XP_SOCK', os.path.expanduser('~/.kx/docker.sock')); label=sys.argv[1]
cleanup(sock); pull(sock,'alpine:latest')
h=create(sock,'doze-xp-gm','alpine:latest',cmd=['sleep','7200']); start(sock,h)
exec_text(sock,h,['sh','-c','apk add --no-cache python3 >/dev/null 2>&1'],timeout=200)
src=open('guest_mem.py').read()
o,e=exec_text(sock,h,['sh','-c',"cat > /tmp/gm.py <<'EOF'\n"+src+"\nEOF\npython3 /tmp/gm.py 0.2,0.2,25,25,25,25,0.2"],timeout=600)
print(f"[{label}]"); print(o,end=''); print(e[:200])
rm(sock,h,vols=True); cleanup(sock)
