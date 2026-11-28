# Vendored: Moby's default seccomp profile

`default.json` is the default seccomp profile of the Docker Engine (Moby), unmodified.

- From: `github.com/moby/profiles/seccomp` v0.2.3, as vendored in `moby/moby` at commit
  `568f755ebeb1ac9c6a8febbda6cd371ea0a9630b` (tag `docker-v29.5.2`, the engine version on the machine this was
  developed on), path `vendor/github.com/moby/profiles/seccomp/default.json`.
- Licence: Apache License 2.0; the upstream `LICENSE` file is beside this one.
- Copyright: the Moby and Docker authors (see the upstream repository's NOTICE and AUTHORS).

`doze-guest` reads it at build time (`include_str!`) and compiles it to a classic-BPF filter at each start
(`src/seccomp/`). The rules about which sections apply (`includes` and `excludes` by capability, architecture and
kernel version) follow `setupSeccomp` in the same package's `seccomp_linux.go`, read at the same commit.

To update: replace `default.json` and `LICENSE` from a newer Moby, change the commit above, and run
`cargo test -p doze-guest seccomp`.

The system-call number tables in `src/seccomp/sysnr_*.rs` are generated from musl 1.2.6's `bits/syscall.h` (MIT
licence) for each architecture; each file says so at its top.
