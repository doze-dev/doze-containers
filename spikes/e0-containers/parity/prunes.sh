#!/bin/bash
# prunes.sh: each prune with a label filter removes only what carries the label. DOCKER names the command.
D=${DOCKER:-docker}; A=public.ecr.aws/docker/library/alpine:3.20
$D pull -q $A >/dev/null
$D volume create --label s=1 v-lab >/dev/null; $D volume create v-plain >/dev/null
$D network create --label s=1 n-lab >/dev/null; $D network create n-plain >/dev/null
$D create --label s=1 --name c-lab $A true >/dev/null; $D create --name c-plain $A true >/dev/null
$D volume prune -af --filter label=s=1 >/dev/null; $D network prune -f --filter label=s=1 >/dev/null; $D container prune -f --filter label=s=1 >/dev/null
$D image prune -af --filter label=s=1 >/dev/null
echo "volumes: $($D volume ls -q | grep -c v-plain) plain, $($D volume ls -q | grep -c v-lab) labelled"
echo "networks: $($D network ls --format '{{.Name}}' | grep -c n-plain) plain, $($D network ls --format '{{.Name}}' | grep -c n-lab) labelled"
echo "containers: $($D ps -a --format '{{.Names}}' | grep -c c-plain) plain, $($D ps -a --format '{{.Names}}' | grep -c c-lab) labelled"
echo "images: alpine kept $($D images -q $A | wc -l | tr -d ' ')"
$D rm -f c-plain >/dev/null; $D volume rm v-plain >/dev/null; $D network rm n-plain >/dev/null
