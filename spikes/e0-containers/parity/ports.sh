#!/bin/bash
# ports.sh: published ports over both address families and both protocols, from this host to containers, with the
# host's own clients (curl, nc, dig). One PASS or FAIL line each, times in ms where they say something. Uses
# whatever DOCKER_HOST is set; DOCKER names the command. SLEEP=1 adds a container that sleeps (`dev.doze.sleep`,
# a Doze label) and is woken by its first datagram and its first connection; DZC names the engine's test client
# for the VM's state (macOS; the engine started with a short warm window, `--warm-secs 5`, so that the VM sleeps).
#
#   DOCKER_HOST=unix://<engine>/docker.sock SLEEP=1 spikes/e0-containers/parity/ports.sh
set -u
D=${DOCKER:-docker}
A=public.ecr.aws/docker/library/alpine:3.20
NGINX=public.ecr.aws/docker/library/nginx:1.27-alpine
P=${PORTS_BASE:-47300}
fails=0
ok() { printf 'PASS  %s\n' "$1"; }
no() { fails=$((fails+1)); printf 'FAIL  %s\n      %s\n' "$1" "$(printf %s "${2:-}" | tr '\n' ' ' | cut -c1-300)"; }
is() { if [ "$2" = "$3" ]; then ok "$1"; else no "$1" "wanted '$2', got '$3'"; fi; }
ms() { perl -MTime::HiRes=time -e 'printf "%d\n", time * 1000'; }
# udp HOST PORT TEXT: sends TEXT as one datagram and prints the first answer (UDP_WAIT seconds at most, 2).
udp() { UDP_WAIT=${UDP_WAIT:-2} perl -MIO::Socket::IP -e '
  my ($h, $p, $t) = @ARGV; my $s = IO::Socket::IP->new(PeerHost => $h, PeerPort => $p, Proto => "udp") or die "socket: $!";
  $s->send($t); my $r = ""; my $rin = ""; vec($rin, fileno($s), 1) = 1;
  if (select(my $rout = $rin, undef, undef, $ENV{UDP_WAIT})) { $s->recv($r, 65535); } print $r;' "$@"; }
# udp_many HOST PORT N SIZE: N clients at once, each its own socket (buffers raised: macOS sends nothing over 9 KiB
# by default), each sends one datagram of SIZE bytes; prints how many got their own datagram back whole.
udp_many() { perl -MIO::Socket::IP -MSocket -e '
  my ($h, $p, $n, $size) = @ARGV; my @s; my $good = 0;
  for my $i (1..$n) { my $s = IO::Socket::IP->new(PeerHost => $h, PeerPort => $p, Proto => "udp") or die; push @s, $s;
    setsockopt($s, Socket::SOL_SOCKET(), Socket::SO_SNDBUF(), 262144); setsockopt($s, Socket::SOL_SOCKET(), Socket::SO_RCVBUF(), 262144);
    $s->send(sprintf("%05d", $i) . ("x" x ($size - 5))); }
  for my $i (1..$n) { my $s = $s[$i-1]; my $rin = ""; vec($rin, fileno($s), 1) = 1; my $r = "";
    if (select(my $rout = $rin, undef, undef, 3)) { $s->recv($r, 65535); }
    $good++ if length($r) == $size && substr($r, 0, 5) eq sprintf("%05d", $i); }
  print $good;' "$@"; }

$D rm -f pt-web pt-udp pt-dns pt-sleep pt-lo pt-v6 >/dev/null 2>&1
$D pull -q $A >/dev/null; $D pull -q $NGINX >/dev/null
# The servers' tools, installed once: a container that installs them at its start would be waiting for the
# network after each wake, not for its program.
T=doze-parity-tools:1
if ! $D image inspect $T >/dev/null 2>&1; then
  for _ in 1 2 3; do
    $D rm -f pt-mk >/dev/null 2>&1
    $D run --name pt-mk $A apk add -q socat busybox-extras dnsmasq && $D commit pt-mk $T >/dev/null && break
    sleep 1   # not longer: a VM that sleeps between tries is a new boot each time
  done
  $D rm -f pt-mk >/dev/null
  $D image inspect $T >/dev/null 2>&1 || { echo "ports.sh: could not make $T (apk add failed three times)"; exit 2; }
fi

# TCP, both families.
$D run -d --name pt-web -p $P:80 $NGINX >/dev/null
sleep 1
is "tcp 127.0.0.1" 200 "$(curl -s -o /dev/null -w '%{http_code}' --max-time 5 http://127.0.0.1:$P/)"
is "tcp [::1]" 200 "$(curl -s -o /dev/null -w '%{http_code}' --max-time 5 "http://[::1]:$P/")"
is "inspect shows both families" "0.0.0.0 ::" "$($D inspect pt-web --format "{{range (index .NetworkSettings.Ports \"80/tcp\")}}{{.HostIp}} {{end}}" | sed 's/ $//')"
$D run -d --name pt-lo -p 127.0.0.1:$((P+1)):80 -p "[::1]:$((P+2)):80" $NGINX >/dev/null
sleep 1
is "tcp bound to 127.0.0.1 only" 200 "$(curl -s -o /dev/null -w '%{http_code}' --max-time 5 http://127.0.0.1:$((P+1))/)"
is "tcp bound to [::1] only" 200 "$(curl -s -o /dev/null -w '%{http_code}' --max-time 5 "http://[::1]:$((P+2))/")"
is "tcp [::1] not on the 127.0.0.1 binding" 000 "$(curl -s -o /dev/null -w '%{http_code}' --max-time 2 "http://[::1]:$((P+1))/")"
$D run -d --name pt-v6 -p "[::]:$((P+3)):80" $NGINX >/dev/null
sleep 1
is "tcp bound to [::] answers on ::1" 200 "$(curl -s -o /dev/null -w '%{http_code}' --max-time 5 "http://[::1]:$((P+3))/")"
is "tcp bound to [::] is IPv6 only" 000 "$(curl -s -o /dev/null -w '%{http_code}' --max-time 2 "http://127.0.0.1:$((P+3))/")"

# UDP echo (socat), both families, many clients, big datagrams.
# socat's PIPE: each datagram back to its sender, whole (EXEC:cat loses an answer above a pipe's atomic size).
$D run -d --name pt-udp -p $((P+10)):7/udp $T socat -b 65536 UDP6-RECVFROM:7,ipv6only=0,fork PIPE >/dev/null
for _ in $(seq 1 50); do [ "$(udp 127.0.0.1 $((P+10)) up)" = up ] && break; sleep 0.2; done
is "udp 127.0.0.1" "hello4" "$(udp 127.0.0.1 $((P+10)) hello4)"
is "udp [::1]" "hello6" "$(udp ::1 $((P+10)) hello6)"
is "udp 50 clients at once, each its own answer" 50 "$(udp_many 127.0.0.1 $((P+10)) 50 100)"
# One after another: socat's `fork` loses some of many large datagrams that arrive at once (16 of 20 came back
# on Moby 29.1.3), which would be the echo server's limit, not the port's.
n=0; for _ in $(seq 1 20); do n=$((n + $(udp_many 127.0.0.1 $((P+10)) 1 8192))); done
is "udp 8 KiB datagrams, 20 clients in turn" 20 "$n"
is "udp 9,300 bytes (over macOS's 9,216 default)" 1 "$(udp_many 127.0.0.1 $((P+10)) 1 9300)"
is "udp 65,507 bytes, the most UDP carries" 1 "$(udp_many 127.0.0.1 $((P+10)) 1 65507)"
is "udp 65,507 bytes over IPv6" 1 "$(udp_many ::1 $((P+10)) 1 65507)"
is "udp [::1] 20 clients" 20 "$(udp_many ::1 $((P+10)) 20 512)"
is "udp inspect shows both families" "0.0.0.0 ::" "$($D inspect pt-udp --format "{{range (index .NetworkSettings.Ports \"7/udp\")}}{{.HostIp}} {{end}}" | sed 's/ $//')"

# A real DNS server answering over a published UDP port (dnsmasq), asked by the host's own resolver tool.
$D run -d --name pt-dns -p $((P+20)):53/udp -p $((P+20)):53/tcp $T dnsmasq -k --no-resolv --no-hosts --address=/probe.test/10.1.2.3 --address=/probe.test/fd00::7 --log-facility=- >/dev/null
for _ in $(seq 1 100); do [ "$(dig +short +time=1 +tries=1 @127.0.0.1 -p $((P+20)) probe.test A 2>/dev/null)" = 10.1.2.3 ] && break; sleep 0.2; done
is "dns over udp, 127.0.0.1" 10.1.2.3 "$(dig +short +time=2 +tries=1 @127.0.0.1 -p $((P+20)) probe.test A)"
is "dns over udp, ::1, AAAA" fd00::7 "$(dig +short +time=2 +tries=1 @::1 -p $((P+20)) probe.test AAAA)"
is "dns over tcp, ::1" 10.1.2.3 "$(dig +short +tcp +time=2 +tries=1 @::1 -p $((P+20)) probe.test A)"
t0=$(ms); n=0; for i in $(seq 1 200); do [ "$(dig +short +time=1 +tries=1 @127.0.0.1 -p $((P+20)) probe.test A)" = 10.1.2.3 ] && n=$((n+1)); done; t1=$(ms)
is "dns 200 questions in a row" 200 "$n"; echo "      200 questions: $((t1 - t0)) ms, $(( (t1 - t0) / 200 )) ms each with dig's own start"

if [ "${SLEEP:-}" = 1 ]; then
  # A container that sleeps after 3 s idle: the first datagram and the first connection wake it; the datagram
  # that woke it is answered, not dropped.
  # The program binds its UDP port a second after its start, as a server that reads its configuration first.
  $D run -d --name pt-sleep --label dev.doze.sleep=3 -p $((P+30)):7/udp -p $((P+31)):80 $T sh -c 'mkdir -p /www && echo awake > /www/index.html; httpd -p 80 -h /www; sleep 1; exec socat UDP6-RECVFROM:7,ipv6only=0,fork PIPE' >/dev/null
  for _ in $(seq 1 50); do [ "$(udp 127.0.0.1 $((P+30)) up)" = up ] && break; sleep 0.2; done
  asleep() { $D inspect pt-sleep --format '{{index .Config.Labels "dev.doze.state"}}'; }
  for _ in $(seq 1 1800); do [ "$(asleep)" = sleeping ] && break; sleep 0.1; done
  is "container asleep" sleeping "$(asleep)"
  t0=$(ms); got=$(UDP_WAIT=10 udp 127.0.0.1 $((P+30)) wake-by-udp); t1=$(ms)
  is "the first datagram wakes it and is answered" wake-by-udp "$got"; echo "      woken by a datagram: $((t1 - t0)) ms to the answer"
  for _ in $(seq 1 1800); do [ "$(asleep)" = sleeping ] && break; sleep 0.1; done
  t0=$(ms); got=$(UDP_WAIT=10 udp ::1 $((P+30)) wake-by-udp6); t1=$(ms)
  is "the first datagram over IPv6 wakes it and is answered" wake-by-udp6 "$got"; echo "      woken over IPv6: $((t1 - t0)) ms"
  for _ in $(seq 1 1800); do [ "$(asleep)" = sleeping ] && break; sleep 0.1; done
  t0=$(ms); got=$(curl -s --max-time 30 "http://[::1]:$((P+31))/"); t1=$(ms)
  is "the first connection over IPv6 wakes it" awake "$got"; echo "      woken by a connection over IPv6: $((t1 - t0)) ms"
  if [ -n "${DZC:-}" ]; then
    # The VM asleep too (no warm window): the datagram wakes the VM and the container.
    for _ in $(seq 1 1800); do [ "$(asleep)" = sleeping ] && break; sleep 0.1; done
    $D stop -t 0 pt-web pt-lo pt-v6 pt-udp pt-dns >/dev/null
    # Nothing runs now: the VM sleeps when the engine's warm window ends (start it with --warm-secs 5).
    vm() { $DZC engine status 2>/dev/null | sed -n 's/.*"vm": *"\([a-z]*\)".*/\1/p' | head -1; }
    for _ in $(seq 1 300); do [ "$(vm)" = asleep ] && break; sleep 0.2; done
    is "the VM asleep" asleep "$(vm)"
    t0=$(ms); got=$(UDP_WAIT=10 udp 127.0.0.1 $((P+30)) wake-the-vm); t1=$(ms)
    is "a datagram wakes the VM and the container" wake-the-vm "$got"; echo "      VM and container woken by a datagram: $((t1 - t0)) ms"
  fi
fi

$D rm -f pt-web pt-udp pt-dns pt-sleep pt-lo pt-v6 >/dev/null 2>&1
echo "fails: $fails"
