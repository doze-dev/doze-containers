#!/usr/bin/env bash
# The workspace check (ci.yml `check` on Linux, `macos-check` on macOS): format, lint, test, the kafka builds the workspace
# runs leave out, the generated and catalogued files, and the docs. Needs bun on PATH.
#
# With no settings it checks everything (a person's run, the nightly run). CI's plan narrows it (tools/ci-plan):
#   CI_CRATES     `-p a -p b …`: lint, test and document only these crates (every crate a change reaches); empty with
#                 CI_SCOPE=none: no Rust at all
#   CI_SCOPE      all (default) | crates | none
#   CI_SIM CI_KAFKA CI_CODEGEN CI_THEMES CI_TOOLS   true/false: the steps of their own (default true)
#   CI_PLATFORM_ONLY  true on macOS: only what can differ by platform (lint, tests, the storage simulation); the
#                 platform-free checks (fmt, generated files, themes, size, fuzz markers, trees, docs) are Linux's
set -euo pipefail
step() { echo "::endgroup::"; echo "::group::$*"; "$@"; }
on() { [ "${!1:-true}" = true ]; }
scope=${CI_SCOPE:-all}
read -r -a crates <<< "${CI_CRATES:-}"
platform_only=${CI_PLATFORM_ONLY:-false}
echo "::group::start"
echo "scope: $scope ${CI_CRATES:-}"

# The planner's own assumptions hold (every tests module #[cfg(test)], every path a crate reads outside itself tied to it),
# and its rules do what their tests say.
if [ "$platform_only" != true ]; then
  step bun tools/ci-plan/guard.ts
  step bun test tools/ci-plan
  step cargo fmt --check
fi

if [ "$scope" = all ]; then
  # The desktop app is left out here: the `macos-app` job lints and tests it.
  step cargo clippy --workspace --exclude doze-app --all-targets -- -D warnings
  step cargo test --workspace --exclude doze-app
elif [ "$scope" = crates ]; then
  step cargo clippy ${crates[@]+"${crates[@]}"} --all-targets -- -D warnings
  step cargo test ${crates[@]+"${crates[@]}"}
fi

if on CI_KAFKA; then
  # The broker without the console (`--no-default-features`) and the console crate on its own: the runs above build the
  # default features only. The lean build is the broker with no HTTP in it (docs/port/weight.md, "lean").
  step cargo clippy --no-default-features -p doze-kafka -p kafka-console --all-targets -- -D warnings
  step cargo test -p kafka-console
  step cargo test -p doze-kafka --no-default-features
  # TLS is in the default build, so the runs above cover it; kafka-server's own TLS tests need its feature named, as the
  # crate keeps it optional.
  step cargo test -p kafka-server --features tls
  step cargo clippy -p kafka-server --all-targets --features tls -- -D warnings
fi
# The storage simulation (random workloads, a disk that fails and loses power at every file operation).
if on CI_SIM; then SIM_SEEDS=200 step cargo test -p kafka-storage -p kafka-meta --features kafka-storage/sim --release; fi

if [ "$platform_only" != true ]; then
  # The generated aws-model crates are what the models and overlays produce (docs/port/aws/PLAN.md, rule 11).
  if on CI_CODEGEN; then step cargo xtask codegen --check; fi
  # The desktop app's look (Graphite, dark and light) is what its own tokens.css gives (apps/doze-app/themes).
  if on CI_THEMES; then step cargo xtask themes --check; fi
  # No source file grows past the hard size limit (xtask lint-size), and every parser has a fuzz target.
  step cargo xtask lint-size
  step cargo xtask fuzz-check
  # The lean kafka build carries no HTTP and the default build carries the console.
  if on CI_KAFKA; then step bun tools/check-kafka-trees.ts; fi
  # doze, the app, the stack daemon and doze-aws link no containers engine crate (they reach it over its socket).
  if [ "$scope" != none ]; then step bun tools/check-containers-trees.ts; fi
  if on CI_TOOLS; then
    # The machine test's and the route diagnostic's pure parts; the tools themselves run by hand on a real machine.
    step bun test tools/machine-test
    step bun test tools/route-diag
  fi
  # Public docs build without broken links.
  if [ "$scope" = all ]; then
    RUSTDOCFLAGS="-D warnings" step cargo doc --workspace --exclude doze-app --no-deps
  elif [ "$scope" = crates ]; then
    RUSTDOCFLAGS="-D warnings" step cargo doc ${crates[@]+"${crates[@]}"} --no-deps
  fi
fi
echo "::endgroup::"
