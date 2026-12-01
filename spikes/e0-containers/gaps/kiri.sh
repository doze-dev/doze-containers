#!/bin/sh
# kiri.sh start|stop: Kiri 0.2.2 headless for this pass, isolated as h2h/products.py runs it (own HOME, data dir and
# socket; 4 CPUs, 2 GiB), in ~/.doze-engine-dev/dzg-kiri with the socket /tmp/dzg-$UID/kiri.sock.
base=$HOME/.doze-engine-dev/dzg-kiri; sock=/tmp/dzg-$(id -u)/kiri.sock
case $1 in
start)
  mkdir -p $base/home $base/data /tmp/dzg-$(id -u)
  cd $base && HOME=$base/home KIRI_DATA_DIR=$base/data KIRI_SOCKET=$sock KIRI_HTTP_PORT=18481 KIRI_HTTPS_PORT=18843 \
    KIRI_CPUS=4 KIRI_MEMORY_MIB=2048 nohup /Applications/Kiri.app/Contents/MacOS/kiri daemon < /dev/null >> $base/daemon.log 2>&1 &
  echo $! > $base/daemon.pid
  for i in $(seq 100); do curl -s --unix-socket $sock http://x/_ping > /dev/null && break; sleep 0.1; done
  curl -s -X POST --unix-socket $sock http://x/kiri/wake; echo; echo "kiri up: unix://$sock";;
stop)
  curl -s -X POST --unix-socket $sock http://x/kiri/sleep > /dev/null 2>&1; sleep 2
  # The daemon is the one whose environment names this pass's socket (daemon.pid may be its shell wrapper's).
  for p in $(pgrep -f "Kiri.app/Contents/MacOS/kiri daemon"); do
    ps eww -p $p | grep -q "KIRI_SOCKET=$sock" && kill -TERM $p
  done; sleep 2;;
esac
