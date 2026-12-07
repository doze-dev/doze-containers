# Doze Containers: the engine's lines

Weight is a feature. `xtask/containers-asset-limits.txt` holds a line for each file of the engine's asset set, and
`cargo xtask containers-assets` fails a set with a file over its line. A line is the measured size on darwin/arm64
plus 5%; the two programs' lines also hold 10,000 B for a Developer ID signature (its certificate chain and
timestamp, which an ad-hoc signature carries none of). A line moves only with a dated entry here saying what grew
and why it is worth it.

macOS sizes move in 16 KiB pages, so one change can measure under a line and the next over it with almost no code
between them: judge growth by `size -m` (`__text`) and `cargo bloat`, not by the file size alone.

## Entries

### 2026-12-04: the lines set

Measured on darwin/arm64: `Image` 9,627,656 B, `initramfs.cpio` 1,493,504 B, `doze-vmm` 196,368 B,
`doze-containersd` 5,278,224 B; each line that plus 5% (the programs' plus 10,000 B).

### 2026-12-07: `doze-containersd` 5,552,200 → 5,847,500 B

Measured 5,559,504 B with private registries (logins, pulls and pushes through one session per request; PRs #27,
#28, #30). The engine had grown to about 5.54 MB since the line was set, with work that ships: folder mounts from
the Mac (#21, #23), the holds and waking/dozing reports (#6, #7, #14-#18), needs-you notices (#8), and the poll
before every Unix-socket read (#22); the registry work then crossed a 16 KiB page. The registry stack itself adds
about 65 KB (+1.1%, measured on aarch64 Linux) and no package: push shares the pull's HTTP agent. New line:
5,559,504 B plus 5%, plus 10,000 B.

### 2026-12-07: `doze-containers` on x86_64 Linux 7,386,000 → 7,755,800 B

Measured 7,386,480 B by CI's `weight-containers` with the same private-registry work (480 B over), for the same
reasons as the macOS line above; 77 packages against a line of 80, unchanged. New line: the measured size plus 5%.
