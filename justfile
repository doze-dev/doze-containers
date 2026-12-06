# Shortcuts for this repository (CI never runs `just`).
set shell := ["bash", "-euo", "pipefail", "-c"]

default:
    @just --list

# The pre-commit checks: fmt, clippy, lint-size, fuzz-check, tests (`cargo xtask gates`).
gates *args:
    cargo xtask gates {{args}}

# CI's `check` job.
ci-check:
    .github/ci/check.sh

# The engine's assets: kernel, initramfs, VM helper, daemon (`cargo xtask containers-assets --help`).
assets *args:
    cargo xtask containers-assets {{args}}

# doze-containersd against its line (xtask/weight-limits.txt).
weight:
    cargo xtask weight doze-containers
