#!/usr/bin/env bash
# Runs real clients against doze-oci-registry: the OCI conformance suite, skopeo, crane, and doze's own puller.
#
#   crates/doze-oci-registry/tests/real-clients.sh [work directory]
#
# Needs a Docker engine whose containers can reach this machine (Colima, Docker Desktop) and network access to pull
# the client images and alpine. It builds and starts `examples/serve.rs` on a fresh directory, runs everything, stops
# the server and prints a summary; the exit status is the number of steps that failed. Logs and the conformance
# report are left in the work directory (default: a new temporary one).
#
# Environment: PORT (5599), HOST_FROM_CONTAINERS (found from host.lima.internal or host.docker.internal),
# CONFORMANCE (v1.1.1), SOURCE_IMAGE (docker://alpine:3.20).
set -u
cd "$(dirname "$0")/../../.."

PORT="${PORT:-5599}"
CONFORMANCE="${CONFORMANCE:-v1.1.1}"
SOURCE_IMAGE="${SOURCE_IMAGE:-docker://alpine:3.20}"
WORK="${1:-$(mktemp -d)}"
mkdir -p "$WORK"
failures=0
summary=()

step() { # step <name> <command...>: runs it, logs it, records pass or fail
  local name="$1"; shift
  echo "== $name"
  echo "== $name: $*" >>"$WORK/steps.log"
  if "$@" >>"$WORK/steps.log" 2>&1; then summary+=("ok    $name"); else summary+=("FAIL  $name"); failures=$((failures + 1)); fi
}

HOST_IP="${HOST_FROM_CONTAINERS:-$(docker run --rm alpine sh -c 'getent hosts host.lima.internal || getent hosts host.docker.internal' | awk '{print $1; exit}')}"
[ -n "$HOST_IP" ] || { echo "cannot find this machine's address from a container; set HOST_FROM_CONTAINERS"; exit 99; }
REG="$HOST_IP:$PORT"

cargo build -p doze-oci-registry --example serve --example pull_with_doze_oci || exit 99
serve() { # serve <store directory>: (re)starts the server on a fresh store
  [ -n "${SERVER_PID:-}" ] && kill "$SERVER_PID" 2>/dev/null && wait "$SERVER_PID" 2>/dev/null
  rm -rf "$1"
  SERVE_LOG=1 target/debug/examples/serve "$1" "0.0.0.0:$PORT" >"$1.log" 2>&1 &
  SERVER_PID=$!
  for _ in $(seq 50); do curl -sf "http://127.0.0.1:$PORT/v2/" >/dev/null && return 0; sleep 0.1; done
  echo "the server did not start"; exit 99
}
trap '[ -n "${SERVER_PID:-}" ] && kill "$SERVER_PID" 2>/dev/null; docker volume rm -f doze-registry-clients >/dev/null 2>&1' EXIT

# ---- 1. The OCI distribution-spec conformance suite, all four workflows, on an empty registry.
conformance() { # conformance <run name> [extra docker args...]
  local run="$1"; shift
  docker rm -f doze-registry-conformance >/dev/null 2>&1
  docker run --name doze-registry-conformance \
    -e OCI_ROOT_URL="http://$REG" -e OCI_NAMESPACE=conf/repo -e OCI_CROSSMOUNT_NAMESPACE=conf/other \
    -e OCI_TEST_PULL=1 -e OCI_TEST_PUSH=1 -e OCI_TEST_CONTENT_DISCOVERY=1 -e OCI_TEST_CONTENT_MANAGEMENT=1 \
    -e OCI_HIDE_SKIPPED_WORKFLOWS=0 -e OCI_DEBUG=0 -e OCI_REPORT_DIR=/report "$@" \
    "ghcr.io/opencontainers/distribution-spec/conformance:$CONFORMANCE" >"$WORK/$run.log" 2>&1
  local status=$?
  rm -rf "$WORK/$run"; docker cp doze-registry-conformance:/report "$WORK/$run" >/dev/null 2>&1
  docker rm doze-registry-conformance >/dev/null 2>&1
  python3 - "$WORK/$run/junit.xml" <<'PY' | tee "$WORK/$run.summary"
import collections, re, sys, xml.etree.ElementTree as ET
counts = collections.defaultdict(collections.Counter)
for case in ET.parse(sys.argv[1]).getroot().iter("testcase"):
    name, status = case.get("name"), case.get("status")
    found = re.search(r"Conformance Tests (Pull|Push|Content Discovery|Content Management)", name)
    if not found:
        continue
    counts[found.group(1)][status] += 1
    if status != "passed":
        print(f"   {status}: {name}")
for workflow in ["Pull", "Push", "Content Discovery", "Content Management"]:
    c = counts[workflow]
    print(f"   {workflow}: {c['passed']} passed, {c['failed']} failed, {c['skipped']} skipped")
PY
  return $status
}
serve "$WORK/store-conformance"
step "conformance $CONFORMANCE, as the suite is by default" conformance conformance-default
serve "$WORK/store-conformance"
step "conformance $CONFORMANCE, with OCI_AUTOMATIC_CROSSMOUNT=0 (what this registry does)" conformance conformance-no-automount -e OCI_AUTOMATIC_CROSSMOUNT=0

# ---- 2. skopeo: a real multi-platform image in, out again, inspected and deleted.
serve "$WORK/store-clients"
docker volume rm -f doze-registry-clients >/dev/null 2>&1; docker volume create doze-registry-clients >/dev/null
skopeo() { docker run --rm -v doze-registry-clients:/work quay.io/skopeo/stable "$@"; }
sha() { docker run --rm -i alpine sha256sum | awk '{print "sha256:" $1}'; }
step "skopeo copy --all $SOURCE_IMAGE into the registry" \
  skopeo copy --all --dest-tls-verify=false "$SOURCE_IMAGE" "docker://$REG/real/alpine:3.20"
UPSTREAM="$(skopeo inspect --raw "$SOURCE_IMAGE" | sha)"
OURS="$(skopeo inspect --raw --tls-verify=false "docker://$REG/real/alpine:3.20" | sha)"
step "skopeo inspect --raw by tag is the upstream index, byte for byte ($UPSTREAM)" test -n "$UPSTREAM" -a "$UPSTREAM" = "$OURS"
BY_DIGEST="$(skopeo inspect --raw --tls-verify=false "docker://$REG/real/alpine@$UPSTREAM" | sha)"
step "skopeo inspect --raw by digest is the same bytes" test "$UPSTREAM" = "$BY_DIGEST"
step "skopeo inspect (config of the default platform)" skopeo inspect --tls-verify=false "docker://$REG/real/alpine:3.20"
step "skopeo copy --all back out to an oci: directory" \
  skopeo copy --all --src-tls-verify=false "docker://$REG/real/alpine:3.20" oci:/work/alpine-out:3.20
OUT="$(docker run --rm -v doze-registry-clients:/work alpine sh -c 'grep -o "sha256:[0-9a-f]*" /work/alpine-out/index.json | head -1')"
step "the index that came out has the digest that went in" test "$UPSTREAM" = "$OUT"
step "every blob that came out hashes to its name" docker run --rm -v doze-registry-clients:/work alpine sh -c \
  'cd /work/alpine-out/blobs/sha256 && n=0 && for f in *; do [ "$(sha256sum "$f" | cut -d" " -f1)" = "$f" ] || exit 1; n=$((n+1)); done; echo "$n blobs"; [ "$n" -gt 10 ]'
step "skopeo list-tags" skopeo list-tags --tls-verify=false "docker://$REG/real/alpine"

# ---- 3. doze's own client pulls what skopeo pushed (it must run before the image is deleted).
step "doze_oci::Puller pulls real/alpine:3.20 into a second store and verifies every blob" \
  target/debug/examples/pull_with_doze_oci "localhost:$PORT/real/alpine:3.20" "$WORK/store-pulled"

# ---- 4. crane: push, pull, list, digest, manifest, a cross-repository copy that mounts, delete.
# crane's image runs as a user that cannot write to a fresh volume, hence --user 0.
crane() { docker run --rm --user 0 -v doze-registry-clients:/work gcr.io/go-containerregistry/crane --insecure "$@"; }
ARCH="$(docker info --format '{{.Architecture}}' | sed 's/aarch64/arm64/; s/x86_64/amd64/')"
step "crane pull one platform to a tarball" crane pull --platform "linux/$ARCH" "$REG/real/alpine:3.20" /work/alpine.tar
step "crane push the tarball to another repository" crane push /work/alpine.tar "$REG/crane/app:v1"
step "crane ls" sh -c "$(declare -f crane); crane ls $REG/crane/app | grep -x v1"
step "crane catalog" sh -c "$(declare -f crane); crane catalog $REG | grep -x crane/app"
DIGEST="$(crane digest "$REG/crane/app:v1")"
step "crane digest is the digest of crane manifest" test -n "$DIGEST" -a "$DIGEST" = "$(crane manifest "$REG/crane/app:v1" | sha)"
step "crane validate (fetches and checks every layer)" crane validate --remote "$REG/crane/app:v1"
MARK="$(wc -l <"$WORK/store-clients.log")"
step "crane copy to a third repository" crane copy "$REG/crane/app:v1" "$REG/crane/mounted:v1"
tail -n "+$((MARK + 1))" "$WORK/store-clients.log" >"$WORK/crane-copy.requests"
step "the copy mounted its blobs (POST ...?mount=...&from=crane/app -> 201) and uploaded none" sh -c \
  "grep -q 'POST /v2/crane/mounted/blobs/uploads/?.*mount=.*-> 201' '$WORK/crane-copy.requests' && ! grep -q '^PATCH\|^PUT /v2/crane/mounted/blobs' '$WORK/crane-copy.requests'"
step "crane digest of the copy is the same" test -n "$DIGEST" -a "$DIGEST" = "$(crane digest "$REG/crane/mounted:v1")"
step "crane delete by digest" crane delete "$REG/crane/app@$DIGEST"
step "after the delete the tag is gone" sh -c "$(declare -f crane); ! crane digest $REG/crane/app:v1"
step "and the copy is untouched" crane validate --remote "$REG/crane/mounted:v1"

# ---- 5. skopeo delete, last, since it removes what the others read.
step "skopeo delete by tag" skopeo delete --tls-verify=false "docker://$REG/real/alpine:3.20"
step "after it, the tag does not resolve" sh -c "$(declare -f skopeo); ! skopeo inspect --raw --tls-verify=false docker://$REG/real/alpine:3.20"

echo
echo "conformance, default settings:";              cat "$WORK/conformance-default.summary"
echo "conformance, OCI_AUTOMATIC_CROSSMOUNT=0:";    cat "$WORK/conformance-no-automount.summary"
printf '%s\n' "${summary[@]}"
echo "$failures failed; logs in $WORK"
exit "$failures"
