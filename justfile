# Shortcuts for this repository (CI never runs `just`).
set shell := ["bash", "-euo", "pipefail", "-c"]

default:
    @just --list

# The checks before a push: fmt, clippy, lint-size, docs, tests (`cargo xtask gates`). A pass stamps the tree for pre-push.
gates *args:
    cargo xtask gates {{args}}

# What this branch needs checked on a Mac (CI has no macOS job); `--all`: every part. What passes is stamped for pre-push.
mac-check *args:
    cargo xtask mac-check {{args}}

# Once per clone: the hooks in .githooks (pre-commit checks the format; pre-push wants a tree that passed gates).
hooks:
    git config core.hooksPath .githooks

# What CI will run for this branch (tools/ci-plan).
ci-plan *args:
    bun tools/ci-plan/plan.ts {{args}}

# CI's `check` job.
ci-check:
    .github/ci/check.sh

# The engine's assets: kernel, initramfs, VM helper, daemon (`cargo xtask containers-assets --help`).
assets *args:
    cargo xtask containers-assets {{args}}

# doze-containersd against its line (xtask/weight-limits.txt).
weight:
    cargo xtask weight doze-containers

# A release's macOS files, built and checked on this Mac: `just release-mac engine/vX.Y.Z [--upload]`, or `--dry-run`.
release-mac *args:
    bun tools/release-mac/release-mac.ts {{args}}
