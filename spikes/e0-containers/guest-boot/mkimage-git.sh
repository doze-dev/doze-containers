#!/bin/sh
# mkimage-git.sh [LAYERS_DIR]
#
# Makes the image `vmtest binds` runs its file tests in: Alpine with git, python3 (mmap, flock, fcntl locks and
# extended attributes from one script language) and attr. Built on the local Docker engine as
# `doze-guest-git:local`, saved, and converted to EROFS layers by doze-oci's `image_to_erofs`, laid out as
# fetch-image.py lays images out:
#
#     LAYERS_DIR/blobs-doze-guest-git/   manifest.json and every blob, named by its hex digest
#     LAYERS_DIR/out-doze-guest-git/     00.erofs, ... (lowest layer first) and config.json
#
# LAYERS_DIR defaults to target-guest/binds-work/layers in the repository.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../../.." && pwd)
layers=${1:-$repo/target-guest/binds-work/layers}
name=doze-guest-git
work=$(mktemp -d "${TMPDIR:-/tmp}/doze-guest-git.XXXXXX")
trap 'rm -rf "$work"' EXIT
printf 'FROM public.ecr.aws/docker/library/alpine:3.20\nRUN apk add --no-cache git python3 attr\n' > "$work/Dockerfile"
docker build -q --platform linux/arm64 -t "$name:local" "$work" >/dev/null
mkdir -p "$work/saved" "$layers/blobs-$name"
docker save "$name:local" | tar -x -C "$work/saved"
python3 - "$work/saved" "$layers/blobs-$name" <<'PY'
import json, os, shutil, sys
saved, blobs = sys.argv[1:3]
blob = lambda digest: os.path.join(saved, "blobs", *digest.split(":"))
index = json.load(open(os.path.join(saved, "index.json")))
digest = index["manifests"][0]["digest"]
manifest = json.load(open(blob(digest)))
# An index of platforms: take the image's own manifest.
if "manifests" in manifest:
    wanted = [m for m in manifest["manifests"] if m.get("platform", {}).get("architecture") == "arm64"]
    digest = (wanted or manifest["manifests"])[0]["digest"]
    manifest = json.load(open(blob(digest)))
shutil.copy(blob(digest), os.path.join(blobs, "manifest.json"))
for part in [manifest["config"]] + manifest["layers"]:
    shutil.copy(blob(part["digest"]), os.path.join(blobs, part["digest"].split(":")[1]))
open(os.path.join(blobs, "config-name"), "w").write(manifest["config"]["digest"].split(":")[1])
PY
tool="$repo/target/release/examples/image_to_erofs"
[ -x "$tool" ] || (cd "$repo" && cargo build -q --release -p doze-oci --example image_to_erofs)
rm -rf "$layers/out-$name"
"$tool" "$layers/blobs-$name" "$layers/out-$name"
cp "$layers/blobs-$name/$(cat "$layers/blobs-$name/config-name")" "$layers/out-$name/config.json"
ls -l "$layers/out-$name"
