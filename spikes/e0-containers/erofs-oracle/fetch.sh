#!/bin/bash
# fetch.sh <repo> <tag>: pulls the linux/arm64 image's manifest, config and layers from Docker Hub (anonymous).
set -euo pipefail
repo=$1; tag=$2; out=$(echo "$repo-$tag" | tr '/:' '__'); mkdir -p "$out"
tok=$(curl -fsS "https://auth.docker.io/token?service=registry.docker.io&scope=repository:$repo:pull" | python3 -c 'import json,sys;print(json.load(sys.stdin)["token"])')
acc='Accept: application/vnd.oci.image.index.v1+json, application/vnd.docker.distribution.manifest.list.v2+json, application/vnd.oci.image.manifest.v1+json, application/vnd.docker.distribution.manifest.v2+json'
curl -fsS -H "Authorization: Bearer $tok" -H "$acc" "https://registry-1.docker.io/v2/$repo/manifests/$tag" -o "$out/index.json"
dig=$(python3 -c '
import json,sys
d=json.load(open(sys.argv[1]))
if "manifests" in d:
    print([m for m in d["manifests"] if m.get("platform",{}).get("architecture")=="arm64" and m["platform"]["os"]=="linux"][0]["digest"])
' "$out/index.json")
if [ -n "$dig" ]; then curl -fsS -H "Authorization: Bearer $tok" -H "$acc" "https://registry-1.docker.io/v2/$repo/manifests/$dig" -o "$out/manifest.json"; else cp "$out/index.json" "$out/manifest.json"; fi
python3 -c '
import json,sys
m=json.load(open(sys.argv[1]))
print(m["config"]["digest"], "config")
for l in m["layers"]: print(l["digest"], l["mediaType"])
' "$out/manifest.json" > "$out/blobs.txt"
while read -r d mt; do
  f="$out/${d#sha256:}"
  [ -s "$f" ] || curl -fsSL -H "Authorization: Bearer $tok" "https://registry-1.docker.io/v2/$repo/blobs/$d" -o "$f"
done < "$out/blobs.txt"
echo "$out"
