// What a changed file means for CI. The rules are tried in this order: EVERYTHING, SCOPED, INERT, then the crate the file
// is in (decide.ts). A path nothing places runs everything, so a new top-level folder is never silently skipped.

/** Every job the plan decides. `gate`, `plan` and `all-green` always run. */
export const JOBS = ["check", "containers-kernel", "containers-guest-root", "weight-containers"] as const;
export type Job = (typeof JOBS)[number];

/** What only a Mac can check, by part. CI has no macOS job for any event (GitHub rarely has a Mac
 * runner free); these were two of its jobs. The same rules plan them, apart from the jobs, and `cargo xtask mac-check`
 * runs both (xtask/src/mac_check.rs, held to this list by its test). */
export const MAC_CHECKS = ["macos-check", "macos-assets"] as const;
export type MacCheck = (typeof MAC_CHECKS)[number];

/** Paths that change how everything builds or is checked: any of them runs the whole CI. */
export const EVERYTHING: RegExp[] = [
  /^\.github\//, // ci.yml and the scripts it runs; engine-release.yml too (it shares ci.yml's cache keys)
  /^xtask\//, // gates, lint-size, weight and its limits, containers-assets (the kernel build included) and its limits
  /^tools\/ci-plan\//, // the planner itself
  /^Cargo\.toml$/, // members, lints, profiles, the SDK's tag
  /^Cargo\.lock$/, // every third-party crate and the SDK's commit
  /^rust-toolchain\.toml$/,
  /^deny\.toml$/,
  /^clippy\.toml$/,
  /^rustfmt\.toml$/,
  /^\.cargo\//,
];

/** Paths that only some jobs, or parts of mac-check, read. No crate compiles them (`guard.test.ts` holds that), so no
 * other job runs. */
export const SCOPED: { path: RegExp; jobs: (Job | MacCheck)[]; why: string }[] = [
  { path: /^crates\/doze-containers\/assets\/kernel\//, jobs: ["containers-kernel"], why: "the kernel's configuration" },
  { path: /^crates\/doze-containers\/vmm\//, jobs: ["macos-assets"], why: "the VM helper's source" },
  { path: /^spikes\/e0-containers\/guest-boot\//, jobs: ["containers-guest-root"], why: "the guest tests' script and its folder" },
  { path: /^\.githooks\//, jobs: ["check", "macos-check"], why: "the hooks, which an xtask test runs" },
  {
    path: /^(tools\/compat\/|docs\/port\/containers\/(compatibility-notes\.toml|COMPATIBILITY\.md)$)/,
    jobs: ["check"],
    why: "the Docker API compatibility page, its notes and its generator, which check.sh runs with --check",
  },
  { path: /^tools\/release-mac\//, jobs: ["check"], why: "the macOS release's scripts, whose tests check.sh runs" },
];

/** Paths no CI job builds, tests or reads. */
export const INERT: RegExp[] = [
  /\.md$/, // docs and notes, wherever they are
  /^docs\//,
  /^LICENSE$/,
  /^NOTICE$/,
  /^spikes\//, // the measurements behind the design (guest-boot is in SCOPED, above)
  /^tools\/private\//, // a proof run by hand, with a set of the engine and docker
  /^packaging\//, // what a release runs (packages, tarball, smoke tests): engine-release.yml's dry run proves it, no job here
  /^crates\/doze-containers\/assets\/linux\//, // the Linux tarball's files: only `containers-assets --linux` reads them
  /^\.gitignore$/,
  /^justfile$/, // a person's shortcuts; CI never runs `just`
  /^\.prototools$/, // a person's tool versions; CI pins its own in ci.yml
];

/** A crate's files that only its own tests, examples and benches compile: a change there reaches that crate, not the
 * crates that depend on it and not a built program. (`src/` is always source, a `#[cfg(test)]` module included.) */
export const TEST_ONLY = /^(tests|examples|benches|proptest-regressions)\//;

/** The programs the jobs and mac-check build, by the crate each is built from (with its normal and build dependencies). */
export const BUILDS: { job: Job | MacCheck; crate: string; what: string }[] = [
  { job: "weight-containers", crate: "doze-containers", what: "doze-containerd" },
  { job: "weight-containers", crate: "dzc", what: "dzc" },
  { job: "macos-assets", crate: "doze-containers", what: "doze-containerd" },
  { job: "macos-assets", crate: "doze-guest", what: "the agent in the initramfs" },
  { job: "containers-kernel", crate: "doze-guest", what: "the agent in the initramfs" },
];

/** The crates the guest tests' script compiles: doze-guest's tests, and doze-ext4's `mkdisk` example for their disks. */
export const GUEST_ROOT_CRATES = ["doze-guest", "doze-ext4"];
