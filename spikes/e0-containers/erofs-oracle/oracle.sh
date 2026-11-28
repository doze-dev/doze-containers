#!/bin/bash
# oracle.sh <name> <repo>: mounts our EROFS layers of an image as an overlay stack in a real Linux kernel and compares
# the result, path by path, with what Docker itself unpacks for the same image digest.
set -euo pipefail
name=$1; repo=$2; here=$(cd "$(dirname "$0")" && pwd)
dig=$(python3 -c "import hashlib,sys;print('sha256:'+hashlib.sha256(open('$here/library_$name/manifest.json','rb').read()).hexdigest())")
docker pull -q "$repo@$dig" >/dev/null
cid=$(docker create "$repo@$dig" true)
docker export "$cid" > "$here/ref-$name.tar"; docker rm "$cid" >/dev/null
cat > "$here/in-container.sh" <<'INNER'
set -eu
apk add -q erofs-utils coreutils findutils tar >/dev/null
cd /work
n=$(ls img/*.erofs | wc -l)
for f in img/*.erofs; do fsck.erofs "$f" >/dev/null || { echo "FSCK FAILED $f"; fsck.erofs "$f" || true; exit 1; }; done
echo "fsck.erofs: $n images clean"
for i in $(seq 0 40); do [ -e /dev/loop$i ] || mknod /dev/loop$i b 7 $i; done
lower=""
for f in $(ls img/*.erofs | sort); do d=/l/$(basename "$f" .erofs); mkdir -p "$d"; mount -t erofs -o loop,ro "$f" "$d"; lower="$d${lower:+:$lower}"; done
mkdir -p /ours /ref
if [ "$n" -gt 1 ]; then mount -t overlay overlay -o ro,lowerdir="$lower" /ours; else mount --bind /l/00 /ours; fi
tar --numeric-owner -xpf ref.tar -C /ref
list() { (cd "$1" && find . -print0 | sort -z | xargs -0 stat -c '%n|%F|%a|%u|%g|%Y|%s|%t,%T|%N' ); }
sums() { (cd "$1" && find . -type f -print0 | sort -z | xargs -0 sha256sum ); }
list /ours > ours.list; list /ref > ref.list; sums /ours > ours.sums; sums /ref > ref.sums
wc -l ours.list ref.list | head -2
tar -cf - ours.list ref.list ours.sums ref.sums > /work/result.tar
INNER
( cd "$here" && mkdir -p stage-$name/img && cp out-$name/*.erofs stage-$name/img/ && cp ref-$name.tar stage-$name/ref.tar && cp in-container.sh stage-$name/ )
cid=$(docker create --privileged alpine:3.20 sh -c 'sh /work/in-container.sh')
docker cp "$here/stage-$name" "$cid:/work" >/dev/null
docker start -a "$cid"
docker cp "$cid:/work/result.tar" "$here/result-$name.tar" >/dev/null; docker rm "$cid" >/dev/null
mkdir -p "$here/result-$name" && tar -xf "$here/result-$name.tar" -C "$here/result-$name"
python3 - "$here/result-$name" <<'PY'
import sys,os
d=sys.argv[1]
skip={"./.dockerenv","./dev","./proc","./sys","./etc/hosts","./etc/hostname","./etc/resolv.conf","./etc/mtab","./dev/console","./dev/pts","./dev/shm","."}
def load(f):
    out={}
    for line in open(os.path.join(d,f),errors="replace"):
        p=line.rstrip("\n").split("|")
        if len(p)<9 or p[0] in skip: continue
        name,kind,mode,uid,gid,mtime,size,dev,quoted=p[0],p[1],p[2],p[3],p[4],p[5],p[6],p[7],"|".join(p[8:])
        if kind=="directory": size="-"
        target=quoted.split(" -> ",1)[1] if " -> " in quoted else ""
        # the reference is unpacked by tar, which does not set a symlink's time
        if kind=="symbolic link": mtime="-"
        out[name]=(kind,mode,uid,gid,mtime,size,dev if "special" in kind else "",target)
    return out
a,b=load("ours.list"),load("ref.list")
only_a=sorted(set(a)-set(b)); only_b=sorted(set(b)-set(a)); diff=[k for k in a if k in b and a[k]!=b[k]]
print("paths ours",len(a),"docker",len(b),"only ours",len(only_a),"only docker",len(only_b),"metadata differs",len(diff))
for k in only_a[:8]: print("  only ours",k,a[k])
for k in only_b[:8]: print("  only docker",k,b[k])
for k in diff[:12]: print("  differs",k,"\n    ours  ",a[k],"\n    docker",b[k])
def sums(f):
    return {l.split("  ",1)[1].rstrip("\n"):l.split("  ",1)[0] for l in open(os.path.join(d,f),errors="replace") if "  " in l}
sa,sb=sums("ours.sums"),sums("ref.sums")
bad=[k for k in sa if k in sb and sa[k]!=sb[k] and k not in skip]
print("file contents compared",len(set(sa)&set(sb)),"different",len(bad)); [print("  content differs",k) for k in bad[:8]]
PY
