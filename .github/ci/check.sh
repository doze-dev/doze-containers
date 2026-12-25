#!/usr/bin/env bash
# The workspace check (ci.yml `check` on Linux, `cargo xtask mac-check` on a Mac): format, lint, test, docs, and the
# repository's own checks. CI_PLATFORM_ONLY=true (the Mac) runs only what can differ by platform: lint and tests.
set -euo pipefail
step() { echo "::endgroup::"; echo "::group::$*"; "$@"; }
platform_only=${CI_PLATFORM_ONLY:-false}
echo "::group::start"
if [ "$platform_only" != true ]; then step cargo fmt --all --check; fi
step cargo clippy --workspace --all-targets -- -D warnings
step cargo test --workspace
if [ "$platform_only" != true ]; then
  # No source file grows past the hard size limit, and every marked parser has its fuzz target.
  step cargo xtask lint-size
  step cargo xtask fuzz-check
  RUSTDOCFLAGS="-D warnings" step cargo doc --workspace --no-deps
  # The CI planner's rules and its assumptions about this tree, the crate graph against cargo's included.
  step bun test tools/ci-plan
  # What the Mac refuses to build or upload, and what the release workflow refuses to publish.
  # (`./`: without it bun looks for tests in the whole checkout, a full target/ included, and runs out of files.)
  step bun test ./tools/release-mac
  # The Docker API compatibility page matches Docker's specification, the router's answers and its notes.
  step bun tools/compat/generate.ts --check
fi
echo "::endgroup::"
