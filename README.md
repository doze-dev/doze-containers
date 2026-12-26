# Doze Containers

The containers engine behind [doze](https://github.com/doze-dev/doze): a Docker-compatible engine that runs your
images in a small VM, sleeps when nothing uses it, and wakes on the first connection. Stacks and containers are peers in
doze; this repository is the engine. doze speaks to it over the containers protocol, which lives in doze's SDK, and
bundles a pinned release of it.

| Crate | What it is |
|---|---|
| `doze-containers` | the daemon (`doze-containerd`), its macOS VM helper (Swift, `vmm/`) and kernel configs (`assets/kernel`) |
| `doze-guest` | PID 1 inside the VM and the container runtime |
| `doze-dockerapi` | the Docker Engine API wire contract |
| `doze-ext4` | the ext4 formatter for volumes |
| `doze-session` | One stream between the engine and the agent, each side sending only what the other has room for |
| `doze-h2` | HTTP/2 and HPACK for the relay of BuildKit's gRPC (not used by the daemon yet) |
| `doze-containers-policy` | the sleep and wake state machines |
| `doze-compose` | the Compose file reader |

From doze's SDK, by git: `doze-oci` (images, blob store, pulls), `doze-oci-registry` (an OCI Distribution registry over
the engine's blob store; in this repository until sdk-v0.12.0), `doze-runspec` (an image and a request to a run plan),
`doze-containers-proto` and `doze-containers-client` (the control and guest protocols), `doze-fs`.

- Build and check: `cargo xtask gates`. Assets: `cargo xtask containers-assets --help`.
- Releases: a tag `engine/vX.Y.Z` on main builds, proves and publishes the engine for macOS arm64 and Linux x86_64 and
  arm64 (`.github/workflows/engine-release.yml`). A dry run, which publishes nothing: the label
  `engine-release-dry-run` on a pull request, or `gh workflow run engine-release --ref main -f version=X.Y.Z -f
  dry_run=true`. What is released and where it goes: `docs/port/containers/PACKAGING.md` §11; who may cut one: `AGENTS.md`.
- Hooks (opt-in): `just hooks`, or `git config core.hooksPath .githooks`. `pre-commit` checks the format; `pre-push`
  refuses a commit whose tree has not passed `cargo xtask gates` (`DOZE_SKIP_GATES=1 git push` bypasses it).
- Contributing, for people and coding agents: `AGENTS.md`. What CI runs for a change: `tools/ci-plan/README.md`.
- Design: `crates/doze-containers/ARCHITECTURE.md`, `docs/port/containers/`. The measurements behind it are in
  `spikes/e0-containers/`.
- History: this repository was cut from doze's at the repository split (2026-12); the full old history is kept in an
  archive.

Docker is a trademark of Docker, Inc. Doze Containers is not affiliated with or endorsed by Docker, Inc.

Licensed under the Apache License 2.0 (`LICENSE`).
