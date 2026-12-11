#!/usr/bin/env bash
# Private registries, checked for real: the stock docker CLI against a real doze-containersd, against
#   (a) doze-oci-registry's `serve` example (doze's SDK, built from a doze checkout) over TLS with a test CA,
#       asking with Bearer and then with Basic, and
#   (b) Docker Hub and ghcr.io, public images: the 401, the anonymous token, the pull.
#
#   spikes/e0-containers/registry-auth/check.sh [work directory]
#
# Everything lives in one throwaway directory (default: a new one under /tmp): the engine's data and socket,
# the docker CLI's config (DOCKER_CONFIG), the registries, the CA. Nothing of the person's is read or written:
# not ~/.docker, not ~/.doze, not a keychain, not the trust store (the daemon is given the CA with SSL_CERT_FILE).
# The docker CLI runs with a PATH that holds no credential helper but the fake one of this folder, so a real
# helper (osxkeychain, desktop) cannot be called even where one is installed. No VM boots: a login, a pull, a
# push and a build of FROM, COPY and LABEL are the host's work.
#
# It builds the daemon and the registry, starts them, runs every step, stops what it started (by PID) and prints
# a summary; the exit status is the number of steps that failed. Logs stay in the work directory.
#
# Needs: docker (the CLI, with the Compose plugin), openssl, curl, the network (Docker Hub, ghcr.io, and a DNS
# name that answers 127.0.0.1, because the engine speaks plain HTTP to `localhost` and this check is about TLS).
# On Linux the daemon runs without a VM and must be root: run the script with sudo there.
#
# Environment: REG_HOST (registry.127.0.0.1.nip.io), PORT (5443; three ports from it are used), PASSWORD,
# CARGO_TARGET_DIR, SKIP_BUILD=1 (use what is built), DOZE_CORE (a checkout of doze-dev/doze, default ../doze: the
# registry has lived in its SDK since sdk-v0.12.0).
set -u
here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../../.." && pwd)
cd "$repo" || exit 99

REG_HOST="${REG_HOST:-registry.127.0.0.1.nip.io}"
PORT="${PORT:-5443}"
PASSWORD="${PASSWORD:-pw-PLANTED-$(od -An -N6 -tx1 /dev/urandom | tr -d ' \n')}"
WORK="${1:-$(mktemp -d /tmp/dzra.XXXXXX)}"
mkdir -p "$WORK"
TARGET="${CARGO_TARGET_DIR:-$repo/target}"
failures=0
summary=()
pids=()

stop_all() {
  for pid in "${pids[@]:-}"; do [ -n "$pid" ] && kill "$pid" 2>/dev/null; done
  wait 2>/dev/null
}
trap stop_all EXIT

# step <name> <command...>: runs it, logs it, records pass or fail
step() {
  local name="$1"; shift
  echo "== $name"
  echo "== $name: $*" >>"$WORK/steps.log"
  if "$@" >>"$WORK/steps.log" 2>&1; then summary+=("ok    $name"); else summary+=("FAIL  $name"); failures=$((failures + 1)); fi
}
# says <text> <command...>: the command's output must hold the text
says() { local text="$1"; shift; local out; out=$("$@" 2>&1); echo "$out"; printf %s "$out" | grep -qF -- "$text"; }
# fails_saying <text> <command...>: the command must fail, and say the text
fails_saying() {
  local text="$1"; shift
  local out
  if out=$("$@" 2>&1); then echo "$out"; echo "it did not fail"; return 1; fi
  echo "$out"
  printf %s "$out" | grep -qF -- "$text"
}
gone() { docker rmi "$@" >/dev/null 2>&1; true; }

is_loopback() {
  if command -v dscacheutil >/dev/null; then dscacheutil -q host -a name "$1" | grep -q 'ip_address: 127.0.0.1'
  else getent hosts "$1" | grep -q '^127.0.0.1'; fi
}
is_loopback "$REG_HOST" || { echo "$REG_HOST does not answer 127.0.0.1 here: set REG_HOST to a name that does"; exit 99; }

if [ -z "${SKIP_BUILD:-}" ]; then
  cargo build -p doze-containers --bins || exit 99
  CARGO_TARGET_DIR="$TARGET" cargo build --manifest-path "${DOZE_CORE:-$repo/../doze}/Cargo.toml" -p doze-oci-registry --example serve || exit 99
fi
DAEMON="$TARGET/debug/doze-containersd"
SERVE="$TARGET/debug/examples/serve"
[ -x "$DAEMON" ] && [ -x "$SERVE" ] || { echo "no $DAEMON or $SERVE"; exit 99; }

# A CA of this run and a certificate for the registry's name.
(
  cd "$WORK" || exit 1
  openssl req -x509 -newkey rsa:2048 -nodes -keyout ca.key -out ca.pem -days 2 -subj "/CN=doze registry-auth check CA" 2>/dev/null
  openssl req -newkey rsa:2048 -nodes -keyout reg.key -out reg.csr -subj "/CN=$REG_HOST" 2>/dev/null
  printf 'subjectAltName=DNS:%s\nbasicConstraints=CA:FALSE\n' "$REG_HOST" >reg.ext
  openssl x509 -req -in reg.csr -CA ca.pem -CAkey ca.key -CAcreateserial -out reg.pem -days 2 -extfile reg.ext 2>/dev/null
) || exit 99
# The system's roots and this CA: the daemon reads SSL_CERT_FILE in place of the trust store.
for roots in /etc/ssl/cert.pem /etc/ssl/certs/ca-certificates.crt; do
  [ -f "$roots" ] && cat "$roots" >"$WORK/roots.pem" && break
done
cat "$WORK/ca.pem" >>"$WORK/roots.pem"

BEARER="$REG_HOST:$PORT"; BASIC="$REG_HOST:$((PORT + 1))"; LIMITED="$REG_HOST:$((PORT + 2))"
serve() { # serve <name> <port> <options...>
  local name="$1" port="$2"; shift 2
  SERVE_LOG=1 "$SERVE" "$WORK/$name-store" "127.0.0.1:$port" --tls "$WORK/reg.pem" "$WORK/reg.key" \
    --origin "https://$REG_HOST:$port" "$@" >"$WORK/$name.log" 2>&1 &
  pids+=($!)
}
accounts=(--account "ana:$PASSWORD:team/app,team/other:team/app,team/other" --account "bo:bo-$PASSWORD::" --public open/app)
serve bearer "$PORT" --auth bearer "${accounts[@]}"
serve basic "$((PORT + 1))" --auth basic "${accounts[@]}"
serve limited "$((PORT + 2))" --auth basic --public open/app --limit-after 0:42

# The engine, in the work directory. It sends a push's blobs in parts of 1 MiB, so that parts are checked too.
mkdir -p "$WORK/assets" "$WORK/docker" "$WORK/bin"
SSL_CERT_FILE="$WORK/roots.pem" "$DAEMON" --data "$WORK/data" --run "$WORK/run" --assets "$WORK/assets" \
  --log "$WORK/daemon.log" --idle-exit-secs never --push-chunk-mb 1 >"$WORK/daemon.out" 2>&1 &
pids+=($!)

# The docker CLI: its own config, and a PATH with no credential helper but the fake one.
ln -sf "$(command -v docker)" "$WORK/bin/docker"
ln -sf "$here/docker-credential-dozefake" "$WORK/bin/docker-credential-dozefake"
plugins=""
for d in /opt/homebrew/lib/docker/cli-plugins /usr/local/lib/docker/cli-plugins /usr/libexec/docker/cli-plugins /usr/lib/docker/cli-plugins "$HOME/.docker/cli-plugins"; do
  if [ -x "$d/docker-compose" ]; then plugins="\"$d\""; break; fi
done
plain_config() { printf '{"auths":{},"cliPluginsExtraDirs":[%s]}\n' "$plugins" >"$WORK/docker/config.json"; }
helper_config() { printf '{"auths":{},"credsStore":"dozefake","cliPluginsExtraDirs":[%s]}\n' "$plugins" >"$WORK/docker/config.json"; }
plain_config
export DOCKER_CONFIG="$WORK/docker" DOCKER_HOST="unix://$WORK/run/docker.sock" DOZEFAKE_STORE="$WORK/helper-store"
export PATH="$WORK/bin:/usr/bin:/bin" DOCKER_BUILDKIT=0
login() { printf %s "$3" | docker login -u "$2" --password-stdin "$1"; }

for _ in $(seq 50); do docker version >/dev/null 2>&1 && break; sleep 0.2; done
step "the engine answers" docker version --format '{{.Server.Version}}'
for port in "$PORT" "$((PORT + 1))"; do
  step "the registry on :$port answers 401 over TLS" says 401 curl -s -o /dev/null -w '%{http_code}' --cacert "$WORK/ca.pem" "https://$REG_HOST:$port/v2/"
done

# (b) Public registries: the anonymous 401, the token, the pull. No account.
step "Docker Hub: pull alpine:3.20 as nobody" docker pull alpine:3.20
step "ghcr.io: pull containerd/busybox:1.36 as nobody" docker pull ghcr.io/containerd/busybox:1.36
step "Docker Hub: a repository that is not there is told in words" fails_saying "wants a login, or has no such repository" docker pull doze-dev-no-such-org/no-such-image:1

mounted() { docker tag alpine:3.20 "$1/team/other:1" && says "Mounted from team/app" docker push "$1/team/other:1"; }
back() { gone "$1/team/app:1" "$1/team/other:1"; docker pull "$1/team/app:1" && docker image inspect "$1/team/app:1" >/dev/null; }
no_access() { login "$1" bo "bo-$PASSWORD" >/dev/null && gone "$1/team/app:1" && fails_saying "no access" docker pull "$1/team/app:1"; }
logged_out() { docker logout "$1" && fails_saying "wants a login" docker pull "$1/team/app:1"; }
in_helper() { grep -q '^store' "$DOZEFAKE_STORE/calls" && ! grep -q '"auth"' "$WORK/docker/config.json"; }
compose_pull() {
  gone "$1/team/app:1"; mkdir -p "$WORK/compose-$2"
  printf 'services:\n  app:\n    image: %s/team/app:1\n' "$1" >"$WORK/compose-$2/compose.yaml"
  docker compose -f "$WORK/compose-$2/compose.yaml" pull && docker image inspect "$1/team/app:1" >/dev/null
}
build_private() {
  gone "$1/team/app:1"; mkdir -p "$WORK/build-$2"
  printf 'FROM %s/team/app:1\nCOPY made.txt /made.txt\nLABEL built=here\n' "$1" >"$WORK/build-$2/Dockerfile"
  echo "made-$2" >"$WORK/build-$2/made.txt"
  docker build -t "$1/team/other:built" "$WORK/build-$2" && docker push "$1/team/other:built"
}
built_back() {
  gone "$1/team/other:built"; docker pull "$1/team/other:built" || return 1
  docker image inspect -f '{{.Config.Labels.built}} {{len .RootFS.Layers}}' "$1/team/other:built" | grep -q '^here 2$'
}

# (a) The local registry, once asking with Bearer and once with Basic.
round() { # round <registry host:port> <bearer|basic>
  local reg="$1" kind="$2"
  plain_config
  docker tag alpine:3.20 "$reg/team/app:1"
  step "$kind: no login, a private pull says what the registry wants" fails_saying "wants a login" docker pull "$reg/team/absent:1"
  step "$kind: no login, a push says the same" says "wants a login" docker push "$reg/team/app:1"
  step "$kind: a wrong password is refused in words" fails_saying "refused the login" login "$reg" ana "not-$PASSWORD"
  step "$kind: docker login (config.json)" says "Login Succeeded" login "$reg" ana "$PASSWORD"
  if [ "$kind" = bearer ]; then
    step "$kind: the CLI kept an identity token" grep -q identitytoken "$WORK/docker/config.json"
  fi
  step "$kind: push a pulled image (its registry's own blobs)" says "digest: sha256:" docker push "$reg/team/app:1"
  step "$kind: the blobs went in parts of 1 MiB" grep -q "^PATCH /v2/team/app/blobs/uploads/" "$WORK/$kind.log"
  step "$kind: another repository of the registry mounts them" mounted "$reg"
  step "$kind: pull it back with the login" back "$reg"
  if [ "$kind" = bearer ]; then
    step "$kind: the identity token was exchanged with the OAuth form" grep -q "^POST /token -> 200" "$WORK/$kind.log"
  fi
  step "$kind: a login without access is told so" no_access "$reg"
  step "$kind: docker logout, and the pull wants a login again" logged_out "$reg"

  # the credential helper road: the CLI asks the helper, the engine sees the same header
  helper_config
  mkdir -p "$DOZEFAKE_STORE"; : >"$DOZEFAKE_STORE/calls"
  step "$kind: docker login through a credential helper" says "Login Succeeded" login "$reg" ana "$PASSWORD"
  step "$kind: the helper holds the login, config.json does not" in_helper
  step "$kind: pull with the helper's login" docker pull "$reg/team/app:1"
  step "$kind: Compose pulls a private image" compose_pull "$reg" "$kind"
  step "$kind: a build FROM a private image, and its own layer pushed" build_private "$reg" "$kind"
  step "$kind: the built image comes back whole" built_back "$reg"
  step "$kind: docker logout erases it from the helper" sh -c "docker logout $reg && grep -q '^erase' '$DOZEFAKE_STORE/calls'"
}
round "$BEARER" bearer
round "$BASIC" basic

plain_config
step "a limit is told with the registry's Retry-After" fails_saying "says to try again in 42 s" docker pull "$LIMITED/open/app:1"
step "the limited registry was asked once" sh -c "[ \"\$(grep -c ' -> 429' '$WORK/limited.log')\" = 1 ]"
step "docker search is refused in words" fails_saying "does not search for images" docker search nginx
notices() { docker events --since 0 --until "$(date +%s)" --filter event=needs-you | tee "$WORK/events.log" | grep -q 'wants a login'; }
step "the notice of a failed pull says what the registry wants" notices

# Nothing of a login anywhere it must not be: the daemon's log, its output, every answer the CLI got, the events.
{
  docker image ls
  docker image ls -q | sort -u | while read -r id; do docker image inspect "$id"; done
  docker info
} >>"$WORK/steps.log" 2>&1
no_leaks() {
  local clean=0 secret
  local basic; basic=$(printf 'ana:%s' "$PASSWORD" | base64)
  for secret in "$PASSWORD" "$basic" doze-test-token- doze-test-refresh-; do
    # the CLI's own steps.log holds this very function's name for the step, never the secret
    if grep -lF -- "$secret" "$WORK/daemon.log" "$WORK/daemon.out" "$WORK/events.log" "$WORK/cli.log"; then clean=1; fi
  done
  return $clean
}
step "the daemon logged the pulls" grep -q "pull $BEARER/team/app:1: " "$WORK/daemon.log"
# what the CLI was told, without the lines this script wrote about its own commands (they hold the password)
grep -v '^== ' "$WORK/steps.log" >"$WORK/cli.log"
step "no password and no token in the daemon's log, the CLI's output or the events" no_leaks

stop_all
echo
printf '%s\n' "${summary[@]}"
echo "$failures failed; logs in $WORK"
exit "$failures"
