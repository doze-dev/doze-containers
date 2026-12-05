#!/usr/bin/env bash
# Fuzz every target of the given crates (ci.yml `fuzz`): each crates/<crate>/fuzz workspace's targets, found on disk, so a
# new target is fuzzed without anyone listing it. All of them build into one target folder, so a dependency they share is
# compiled once (and cached by the nightly run).
#
#   .github/ci/fuzz.sh <seconds per target> <crate>...     or "all" for every crate with a fuzz workspace
#
# Needs a nightly toolchain and cargo-fuzz. A target's input size, extra corpora and libFuzzer flags are below; the rest take
# 64 KiB inputs and their seeds/<target> folder when there is one.
set -euo pipefail
secs=${1:?usage: fuzz.sh <seconds> <crate>... | all}
shift
root=$(cd "$(dirname "$0")/../.." && pwd)
target_dir="$root/target/fuzz"
# The host's own triple: a prebuilt cargo-fuzz (a static musl binary) would otherwise build for its own, which the
# toolchain has no standard library for.
host=$(rustc -vV | sed -n 's/^host: //p')

crates=("$@")
if [ "${crates[*]:-}" = "all" ] || [ "${#crates[@]}" -eq 0 ]; then
  crates=()
  for d in "$root"/crates/*/fuzz; do [ -f "$d/Cargo.toml" ] && crates+=("$(basename "$(dirname "$d")")"); done
fi

# The flags each target had in the hand-written list this replaced (ci.yml before 2026-12-05), by <crate>/<target>.
flags() {
  case "$1" in
    kafka-wire/*|doze-module-proto/fuzz_frame) echo "-max_len=1048576" ;;
    kafka-auth/plain|kafka-auth/scram_*) echo "-max_len=524288" ;;
    doze-bolt/*) echo "-max_len=131072" ;;
    doze-engine/fuzz_glob) echo "-max_len=512 -timeout=2" ;;
    doze-engine/fuzz_env) echo "-max_len=65536" ;;
    doze-control/fuzz_text) echo "-max_len=256" ;;
    doze-config/fuzz_psl) echo "-max_len=512" ;;
    doze-fetch/*) echo "-max_len=65536 -rss_limit_mb=512" ;;
    doze-module-temporal/*) echo "" ;;
    doze-engine/*|doze-names/*|doze-cli/*|doze-display/*|doze-hcl/*|doze-config/*|doze-detect/*|doze-journal/*|doze-daemon/*|doze-logstore/*|kafka-auth/*|kafka-console/*) echo "-max_len=4096" ;;
    *) echo "-max_len=65536" ;;
  esac
}
# Corpora beyond corpus/<target> and seeds/<target>, relative to the fuzz folder.
extra() {
  case "$1" in
    doze-projects/fuzz_rawscan) echo "../tests/fixtures/updates" ;;
    doze-control/fuzz_codec) echo "../testdata/go/live" ;;
    doze-config/fuzz_load) echo "../testdata/oracle/files" ;;
  esac
}

failed=()
for c in "${crates[@]}"; do
  dir="$root/crates/$c/fuzz"
  [ -f "$dir/Cargo.toml" ] || { echo "crates/$c has no fuzz workspace"; exit 1; }
  echo "::group::$c"
  # A fuzz workspace has no lock of its own, so cargo would resolve the newest of everything (a rustls release that
  # deprecated an API the crate uses failed every target under -D warnings). Start from the workspace's lock instead:
  # the fuzzers then build the versions doze ships, and cargo adds only what the fuzz crate alone needs.
  [ -f "$dir/Cargo.lock" ] || cp "$root/Cargo.lock" "$dir/Cargo.lock"
  targets=$(cd "$dir" && cargo fuzz list)
  for t in $targets; do
    corpora=("corpus/$t")
    mkdir -p "$dir/corpus/$t"
    [ -d "$dir/seeds/$t" ] && corpora+=("seeds/$t")
    for e in $(extra "$c/$t"); do corpora+=("$e"); done
    # shellcheck disable=SC2046
    if ! (cd "$dir" && cargo fuzz run --target "$host" --target-dir "$target_dir" "$t" "${corpora[@]}" -- -max_total_time="$secs" $(flags "$c/$t")); then
      failed+=("$c/$t")
      echo "::error::fuzz target $c/$t failed (a crash leaves its input in crates/$c/fuzz/artifacts/$t, uploaded with this run)"
    fi
  done
  echo "::endgroup::"
done
if [ "${#failed[@]}" -gt 0 ]; then
  echo "failed: ${failed[*]}"
  exit 1
fi
