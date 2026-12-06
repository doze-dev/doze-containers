# Source this: where the engine under test keeps things.
#
# macOS: the product's layout under Doze's home (DOZE_HOME, else ~/.doze-engine-dev/home: never the real ~/.doze, which a running Doze uses), as the daemon's `--home` and
# doze-containers-client's `Dirs::under` compute it (docs/port/containers/INTEGRATION-PLAN.md, W3):
#   DATA  <home>/containers/data                 (kept between runs, so images are fetched once)
#   RUN   <home>/containers/run                  if RUN/engine.sock is at most 103 bytes (a Unix socket's limit),
#         $TMPDIR/doze-containers-<FNV-1a of home> otherwise
#   log   <home>/containers/logs/engine.log      (DOZE_HOME is exported, so the daemon `dzc-test` starts writes there)
# DOZE_CONTAINERS_DATA and DOZE_CONTAINERS_RUN, when set, still win (the other passes' env.sh files set both to
# their own instance). With either set and no DOZE_HOME, the home is not exported and the daemon's log stays
# RUN/daemon.log (its standard error, as `dzc-test` starts it). DOZE_CONTAINERS_LOG says which, for scripts that read it.
here=$(cd "$(dirname "${BASH_SOURCE[0]:-$0}")" && pwd)
repo=$(cd "$here/../../.." && pwd)
if [ "$(uname -s)" = Linux ]; then
  # A Linux host: the engine as installed (spikes/e0-containers/linux/install.sh), run as root, with the system's
  # paths (a root service does not follow one person's home).
  export DOZE_CONTAINERS_DATA="${DOZE_CONTAINERS_DATA:-/var/lib/doze-containers}"
  export DOZE_CONTAINERS_RUN="${DOZE_CONTAINERS_RUN:-/run/doze-containers}"
  export DOZE_CONTAINERS_ASSETS="${DOZE_CONTAINERS_ASSETS:-/usr/local/lib/doze-containers}"
  export DZC="${DZC:-/usr/local/lib/doze-containers/dzc-test}"
  export DOZE_CONTAINERS_LOG="${DOZE_CONTAINERS_LOG:-$DOZE_CONTAINERS_RUN/daemon.log}"
fi
if [ "$(uname -s)" != Linux ] && { [ -n "${DOZE_HOME:-}" ] || { [ -z "${DOZE_CONTAINERS_DATA:-}" ] && [ -z "${DOZE_CONTAINERS_RUN:-}" ]; }; }; then
  doze_home="${DOZE_HOME:-$HOME/.doze-engine-dev/home}"
  export DOZE_HOME="$doze_home"
  doze_c="${doze_home%/}/containers"
  doze_run="$doze_c/run"
  if [ "$(printf %s "$doze_run/engine.sock" | wc -c)" -gt 103 ]; then   # bytes, as the socket's path counts them
    # The hash is of the home exactly as given (Dirs::under hashes the path's bytes).
    doze_hash=$(perl -MMath::BigInt -e '$m = Math::BigInt->new(2)**64; $p = Math::BigInt->from_hex("100000001b3");
      $h = Math::BigInt->from_hex("cbf29ce484222325");
      for $b (unpack("C*", $ARGV[0])) { $h->bxor($b); $h->bmul($p)->bmod($m); }
      $x = substr($h->as_hex, 2); print "0" x (16 - length $x), $x' "$doze_home")
    doze_tmp="${TMPDIR:-/tmp}"
    doze_run="${doze_tmp%/}/doze-containers-$doze_hash"
  fi
  export DOZE_CONTAINERS_DATA="${DOZE_CONTAINERS_DATA:-$doze_c/data}"
  export DOZE_CONTAINERS_RUN="${DOZE_CONTAINERS_RUN:-$doze_run}"
  export DOZE_CONTAINERS_LOG="$doze_c/logs/engine.log"
  # The one-time dev move: the store the engine's development used before W3 (~/.doze-engine-dev/data) becomes the
  # default home's data directory. Never done here: engine/dev-move.sh does it, with the daemon stopped.
  if [ "$DOZE_CONTAINERS_DATA" = "$HOME/.doze-engine-dev/home/containers/data" ] && [ -d "$HOME/.doze-engine-dev/data" ] \
     && [ ! -e "$DOZE_CONTAINERS_DATA" ]; then
    echo "env.sh: the dev store is still at ~/.doze-engine-dev/data; move it once with $here/dev-move.sh" >&2
  fi
  unset doze_home doze_c doze_run doze_hash doze_tmp
fi
export DOZE_CONTAINERS_LOG="${DOZE_CONTAINERS_LOG:-$DOZE_CONTAINERS_RUN/daemon.log}"
# The newest asset set `cargo xtask containers-assets` built in this tree (each set is its own directory, with a
# manifest the daemon checks), unless DOZE_CONTAINERS_ASSETS names one.
newest=$(ls -td "$repo"/target/containers-assets/*/manifest.json 2>/dev/null | head -1)
export DOZE_CONTAINERS_ASSETS="${DOZE_CONTAINERS_ASSETS:-${newest%/manifest.json}}"
export DZC="${DZC:-$repo/target/release/dzc-test}"
export DOZE_DOCKER_HOST="unix://$DOZE_CONTAINERS_RUN/docker.sock"
