#!/usr/bin/env bash
# doze-os and the module protocol (ci.yml `os` on Linux and Windows, `macos-os` on macOS; see the job's comment for why
# every target runs it).
#
# CI's plan narrows it (tools/ci-plan):
#   CI_OS_PKGS    space-separated: only these of the packages below (default: all of them)
#   CI_OS_PLAIN   false on Linux x64, where `check` has already run these packages' tests with default features: there
#                 only the lint with test-support, doze-fetch's live registry test and the feature builds run (default true)
set -euo pipefail
step() { echo "::endgroup::"; echo "::group::$*"; "$@"; }
echo "::group::start"

# Postgres for the tree test: the Linux images ship one; the Windows x64 image sets PGBIN itself.
d=$(ls -d /usr/lib/postgresql/*/bin 2>/dev/null | sort -V | tail -1 || true)
if [ -n "$d" ]; then export PGBIN="$d"; fi

all=(doze-os doze-module-proto doze-module doze-module-host doze-module-test doze-module-release
  doze-resp doze-module-valkey doze-module-kvrocks doze-module-temporal doze-module-mariadb doze-names
  doze-control doze-projects doze-journal doze-display doze-desk doze-cli doze-doctor
  doze-logstore doze-bind doze-fetch doze-detect doze-hcl doze-config doze-engine doze-daemon)
want=" ${CI_OS_PKGS:-${all[*]} doze-module-derive} "
pkgs=()
for p in "${all[@]}"; do [[ "$want" == *" $p "* ]] && pkgs+=(-p "$p"); done
derive=()
[[ "$want" == *" doze-module-derive "* ]] && derive=(-p doze-module-derive)
feat=()
# doze-control's test support, when it is among them (cargo refuses a feature of a package none of the selected ones has).
[[ "$want" == *" doze-control "* ]] && feat=(--features doze-control/test-support)
names=false
[[ "$want" == *" doze-names "* ]] && names=true
echo "packages: ${pkgs[*]+"${pkgs[*]}"} ${derive[*]+"${derive[*]}"}"

if [ "${#pkgs[@]}" -gt 0 ] || [ "${#derive[@]}" -gt 0 ]; then
  step cargo clippy ${pkgs[@]+"${pkgs[@]}"} ${derive[@]+"${derive[@]}"} --all-targets ${feat[@]+"${feat[@]}"} -- -D warnings
fi
if [ "${CI_OS_PLAIN:-true}" = true ]; then
  # doze-fetch's live test checks what the real registry publishes (its signed catalogue and key) for this runner's platform.
  if [ "${#pkgs[@]}" -gt 0 ]; then DOZE_LIVE_REGISTRY=1 step cargo test ${pkgs[@]+"${pkgs[@]}"} --no-fail-fast -- --nocapture; fi
elif [[ "$want" == *" doze-fetch "* ]]; then
  DOZE_LIVE_REGISTRY=1 step cargo test -p doze-fetch --no-fail-fast -- --nocapture
fi
if [ "$names" = true ]; then
  # doze-names with the network daemon (tun-rs; the root end-to-end test skips itself here).
  step cargo clippy -p doze-names --features netd --all-targets -- -D warnings
  step cargo test -p doze-names --features netd --no-fail-fast
  # doze-names with machine setup and trust (every system's scripts are tested on every system).
  step cargo clippy -p doze-names --features setup --all-targets -- -D warnings
  step cargo test -p doze-names --features setup --no-fail-fast
fi
echo "::endgroup::"
