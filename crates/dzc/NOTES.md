# dzc

The command of doze-containers on its own (`dzc`, PACKAGING.md §11). It is a main of a few lines over doze's
`doze-containers-cli`, taken by SDK tag: the command tree, every word (`doze-containers-view`), the live view
(`dzc top`, `doze-containers-tui`) and the real machine they run on (`doze_containers_cli::process`). The same library
is `doze containers` inside doze, with `Invocation::doze()`; here it is `Invocation::dzc()`, so every "fix:" and "Next:"
line names `dzc`.

- No behaviour lives here. Something `dzc` lacks is a change to the library in doze-dev/doze, then a new SDK tag.
- Docker's own verbs (`run`, `ps`, `exec`, `pull`) stay Docker's: `dzc` alone is the list, `dzc env` points a `docker`
  at the engine.
- On a Mac it is also doze's network and repair helper: `__doze-netd` and `--doze-fixd`, answered by the library before
  its own commands (PACKAGING.md §4, "Names on a Mac without doze").
- It never links the engine: it speaks the control protocol through `doze-containers-client`, as doze does.
- Its version is the engine's (`crates/doze-containers/Cargo.toml`); a release holds all three to its tag.
- Weight: its own line in `xtask/weight-limits.txt`, reasons in `docs/port/containers/WEIGHT.md`.
- Built for a release by `cargo xtask dzc` (macOS: signed as the engine's programs are) and, on Linux, inside
  `cargo xtask containers-assets --linux` as the tarball's `bin/dzc`.
