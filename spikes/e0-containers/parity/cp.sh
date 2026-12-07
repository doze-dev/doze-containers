#!/bin/bash
# cp.sh WORKDIR: `docker cp` both ways (files, folders, tar streams in and out, owners with and without -a, links,
# a stopped and a never-started container, a volume and a bind, 100 MiB each way), one "case: result" line each, so
# two engines' answers can be compared line by line: Doze against Moby on the same Linux host, or Doze on the Mac
# against Moby on Linux (then the host-side owners and modes differ by the host's umask and /tmp's group, nothing
# else). Uses whatever DOCKER_HOST is set; DOCKER names the command (`DOCKER="sudo docker"`). WORKDIR is made
# afresh: put it under /tmp, never the home folder. The two "time" lines go to standard error.
#
#   DOCKER_HOST=unix://<engine>/docker.sock spikes/e0-containers/parity/cp.sh /tmp/cpw > doze.txt
#   DOCKER="sudo docker" spikes/e0-containers/parity/cp.sh /tmp/cpw > moby.txt; diff moby.txt doze.txt
set -u
export COPYFILE_DISABLE=1   # macOS's tar adds ._ files otherwise
W=$1; D=${DOCKER:-docker}
A=public.ecr.aws/docker/library/alpine:3.20
rm -rf "$W"; mkdir -p "$W/src/sub dir" "$W/out"
cd "$W" || exit 2
printf 'hello\n' > src/a.txt; chmod 640 src/a.txt
printf 'deep\n' > "src/sub dir/b é.txt"
ln -s a.txt src/link
mkdir -p src/empty
head -c 104857600 /dev/urandom > big.bin
sum() { if command -v sha256sum >/dev/null; then sha256sum "$1" | cut -c1-16; else shasum -a 256 "$1" | cut -c1-16; fi; }
r() { printf '%s: %s\n' "$1" "$(printf %s "$2" | tr '\n' '|' | sed 's/|$//')"; }
x() { $D exec "$@" 2>&1; }
ms() { perl -MTime::HiRes=time -e 'printf "%d\n", time * 1000'; }

$D rm -f cpk cpu cps >/dev/null 2>&1
$D pull -q $A >/dev/null
$D run -d --name cpk $A sleep 3600 >/dev/null
$D run -d --name cpu -u 1234:5678 $A sleep 3600 >/dev/null
x cpk sh -c 'mkdir -p /data/dir && echo c > /data/dir/c.txt && chown 33:44 /data/dir/c.txt && ln -s /etc/hostname /data/abs && mkfifo /data/fifo 2>/dev/null; echo x > /data/plain'

# host to container
$D cp src/a.txt cpk:/tmp/ 2>&1; r "in file" "$(x cpk stat -c '%n %u:%g %a %s' /tmp/a.txt)"
$D cp src cpk:/tmp/newdir 2>&1; r "in dir to new" "$(x cpk sh -c 'cd /tmp/newdir && find . | sort && stat -c "%u:%g %a" . a.txt "sub dir/b é.txt" && readlink link')"
x cpk mkdir -p /tmp/have >/dev/null; $D cp src cpk:/tmp/have 2>&1; r "in dir to existing" "$(x cpk find /tmp/have | sort)"
$D cp src/. cpk:/tmp/have 2>&1; r "in dir contents" "$(x cpk ls -A /tmp/have | sort)"
$D cp src/a.txt cpk:/tmp/renamed.txt 2>&1; r "in file renamed" "$(x cpk cat /tmp/renamed.txt)"
r "in dir onto file" "$($D cp src cpk:/tmp/renamed.txt 2>&1 | sed 's/Error response from daemon: //')"
r "in to missing parent" "$($D cp src/a.txt cpk:/nope/deeper/a.txt 2>&1 | sed 's/Error response from daemon: //')"
$D cp -a src/a.txt cpu:/tmp/archived.txt 2>&1; r "in -a as user" "$(x cpu stat -c '%u:%g %a' /tmp/archived.txt)"
$D cp src/a.txt cpu:/tmp/plain.txt 2>&1; r "in no -a as user" "$(x cpu stat -c '%u:%g %a' /tmp/plain.txt)"
(cd src && tar -cf - a.txt "sub dir") | $D cp - cpk:/tmp/fromtar 2>&1 || x cpk mkdir -p /tmp/fromtar
x cpk mkdir -p /tmp/fromtar >/dev/null; (cd src && tar -cf - a.txt "sub dir") | $D cp - cpk:/tmp/fromtar 2>&1
r "in tar stream" "$(x cpk find /tmp/fromtar | sort)"
r "in tar to file" "$( (cd src && tar -cf - a.txt) | $D cp - cpk:/tmp/a.txt 2>&1 | sed 's/Error response from daemon: //')"
t0=$(ms); $D cp big.bin cpk:/tmp/big.bin 2>&1; t1=$(ms)
r "in 100 MiB" "$(x cpk sha256sum /tmp/big.bin | cut -c1-16) vs $(sum big.bin)"; echo "time in 100 MiB: $((t1 - t0)) ms" >&2

# container to host
$D cp cpk:/data/dir out/ 2>&1; r "out dir" "$(cd out && find dir | sort && stat -c '%a' dir/c.txt 2>/dev/null || stat -f '%Lp' dir/c.txt)"
$D cp cpk:/data/dir/. out/contents 2>&1; r "out dir contents" "$(ls -A out/contents)"
$D cp cpk:/data/abs out/abs 2>&1; r "out symlink" "$(readlink out/abs)"
$D cp -L cpk:/data/abs out/absL 2>&1; r "out symlink -L" "$(test -L out/absL && echo link || cat out/absL | wc -c | tr -d ' ')"
r "out stream" "$($D cp cpk:/data/dir - | tar -tvf - | awk '{print $1, $2, $NF}' | sed 's#[0-9]*/[0-9]*#ids#')"
r "out stream owners" "$($D cp cpk:/data/dir - | tar -tvnf - | awk '{print $2, $NF}')"
r "out missing" "$($D cp cpk:/nope out/ 2>&1 | sed 's/Error response from daemon: //')"
r "out to stdout file" "$($D cp cpk:/data/plain - | tar -xOf -)"
t0=$(ms); $D cp cpk:/tmp/big.bin out/big.bin 2>&1; t1=$(ms)
r "out 100 MiB" "$(sum out/big.bin)"; echo "time out 100 MiB: $((t1 - t0)) ms" >&2
r "out proc file" "$($D cp cpk:/etc/hostname - | tar -tf -)"

# a stopped container, both ways
$D stop -t 0 cpk >/dev/null
$D cp src/a.txt cpk:/tmp/stopped.txt 2>&1
$D cp cpk:/tmp/stopped.txt out/stopped.txt 2>&1; r "stopped both ways" "$(cat out/stopped.txt)"
$D cp cpk:/tmp/newdir out/stoppeddir 2>&1; r "stopped dir out" "$(cd out/stoppeddir && find . | sort)"
$D start cpk >/dev/null; r "stopped kept after start" "$(x cpk cat /tmp/stopped.txt)"

# a container never started
$D create --name cps $A cat /x >/dev/null
$D cp src/a.txt cps:/x 2>&1; r "created then cp in" "$($D start -a cps 2>&1)"

# a named volume and a bind
$D rm -f cpv >/dev/null 2>&1; $D volume rm cpvol >/dev/null 2>&1
mkdir -p "$W/bind"; echo b > "$W/bind/f"
$D run -d --name cpv -v cpvol:/vol -v "$W/bind:/bind" $A sleep 3600 >/dev/null
$D cp src/a.txt cpv:/vol/ 2>&1; r "into volume" "$(x cpv cat /vol/a.txt)"
$D cp src/a.txt cpv:/bind/ 2>&1; r "into bind" "$(cat "$W/bind/a.txt" 2>&1)"
$D cp cpv:/bind/f out/bindf 2>&1; r "out of bind" "$(cat out/bindf)"
$D rm -f cpk cpu cps cpv >/dev/null; $D volume rm cpvol >/dev/null
rm -f big.bin out/big.bin
