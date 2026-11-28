#!/bin/sh
# run.sh <test> <dir of NN.erofs>: boots our kernel with the layer images as disks and runs the image's program.
# <test> is postgres, node or alpine (see init.sh).
set -eu
here=$(cd "$(dirname "$0")" && pwd)
exec "$here/boot" "$here/../vz/Image-run" "$here/../vz/initramfs-run.cpio" 1024 "doze_test=$1" $(ls "$2"/*.erofs | sort)
