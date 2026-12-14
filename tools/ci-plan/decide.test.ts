// The planner's rules, on this repository's shape written out by hand: doze-containers is built from the policy, the
// Docker API and ext4, and its tests use doze-guest; doze-compose stands alone.
import { describe, expect, test } from "bun:test";
import { decide, MACOS_JOBS, MACOS_OFF, MACOS_ON_PRS, place } from "./decide";
import { builtFrom, reached, workspace } from "./graph";
import { DIFF } from "./plan";
import { JOBS, type Job } from "./rules";

const manifest = (name: string, deps: string[] = [], dev: string[] = [], extra = "") =>
  `[package]\nname = "${name}"\n[dependencies]\nserde = "1"\n${deps.map((d) => `${d} = { path = "../${d}" }`).join("\n")}\n[dev-dependencies]\n${dev.map((d) => `${d} = { path = "../${d}" }`).join("\n")}\n${extra}`;

const WS = workspace(
  new Map([
    ["crates/doze-containers", manifest("doze-containers", ["doze-containers-policy", "doze-dockerapi", "doze-ext4"], ["doze-guest"])],
    ["crates/doze-containers-policy", manifest("doze-containers-policy")],
    ["crates/doze-dockerapi", manifest("doze-dockerapi")],
    ["crates/doze-ext4", manifest("doze-ext4")],
    ["crates/doze-guest", manifest("doze-guest")],
    ["crates/doze-compose", manifest("doze-compose")],
    ["xtask", manifest("xtask")],
  ]),
);

const ran = (...files: string[]) => {
  const p = decide(WS, { files });
  return JOBS.filter((j) => p.jobs[j].run);
};
const ALL: Job[] = [...JOBS];
const CHECKS: Job[] = ["check", "macos-check"];
const DAEMON: Job[] = ["check", "macos-check", "macos-assets", "weight-containers"];

describe("the graph", () => {
  test("reads normal, dev, target and renamed dependencies", () => {
    const ws = workspace(
      new Map([
        ["crates/a", manifest("a", [], [], '[target.\'cfg(unix)\'.dependencies]\nb = { path = "../b" }\n[build-dependencies]\nsee = { path = "../c", package = "c" }')],
        ["crates/b", manifest("b")],
        ["crates/c", manifest("c")],
        ["crates/d", manifest("d", [], ["a"])],
      ]),
    );
    expect([...builtFrom(ws, "a")].sort()).toEqual(["a", "b", "c"]);
    expect([...builtFrom(ws, "d")]).toEqual(["d"]);
    expect([...reached(ws, ["c"])].sort()).toEqual(["a", "c", "d"]);
  });
  test("a third-party crate is not a member", () => {
    expect([...(WS.builds.get("doze-guest") ?? [])]).toEqual([]);
  });
});

describe("everything", () => {
  test.each([
    ".github/workflows/ci.yml",
    ".github/workflows/engine-release.yml",
    ".github/ci/check.sh",
    "xtask/src/containers_kernel.rs",
    "xtask/weight-limits.txt",
    "xtask/containers-asset-limits.txt",
    "tools/ci-plan/rules.ts",
    "Cargo.toml",
    "Cargo.lock",
    "rust-toolchain.toml",
    "deny.toml",
    "clippy.toml",
    "rustfmt.toml",
    ".cargo/config.toml",
  ])("%s runs every job", (file) => {
    const p = decide(WS, { files: ["README.md", file] });
    expect(p.full).toBe(true);
    expect(JOBS.filter((j) => p.jobs[j].run)).toEqual(ALL);
  });
  test.each(["newdir/file.rs", "tools/other/x.ts", ".gitattributes", "crates/doze-gone/src/lib.rs", "crates/README.txt"])("%s is placed by no rule, so every job runs", (file) => {
    const p = decide(WS, { files: [file, "docs/port/containers/PLAN.md"] });
    expect(p.full).toBe(true);
    expect(p.unplaced).toEqual([file]);
  });
  test("a full run needs no files", () => {
    const p = decide(WS, { files: [], full: "the nightly run" });
    expect(p.full).toBe(true);
    expect(p.why).toBe("the nightly run");
    expect(Object.values(p.jobs).every((j) => j.run)).toBe(true);
  });
});

describe("nothing", () => {
  test("docs, notes, licences, spikes and packaging run no job", () => {
    const files = ["README.md", "SECURITY.md", "AGENTS.md", "docs/port/containers/STATUS.md", "docs/port/containers/decisions/x.png", "LICENSE", "NOTICE"];
    expect(ran(...files, "crates/doze-guest/NOTES.md", "crates/doze-containers/notes/HISTORY.md", "crates/doze-containers/ARCHITECTURE.md")).toEqual([]);
    expect(ran("spikes/e0-containers/x2_wake.py", "spikes/e0-containers/kernel/build.sh", "packaging/linux/nfpm-doze-containers.yaml")).toEqual([]);
    // The release's files: engine-release.yml's dry run is their check, not a job of ci.yml.
    expect(ran("packaging/release/verify-set.sh", "packaging/darwin/smoke.sh", "packaging/linux/smoke.sh", "packaging/homebrew/doze-containers.rb.tmpl")).toEqual([]);
    expect(ran("justfile", ".prototools", ".gitignore", "crates/doze-containers/assets/linux/install.sh")).toEqual([]);
  });
  test("no change at all runs no job", () => {
    const p = decide(WS, { files: [] });
    expect(p.full).toBe(false);
    expect(Object.values(p.jobs).some((j) => j.run)).toBe(false);
  });
});

describe("a crate's source", () => {
  test("the daemon: the checks, its weight and its macOS build; not the kernel, not the guest tests", () => {
    expect(ran("crates/doze-containers/src/serve.rs")).toEqual(DAEMON);
    expect(ran("crates/doze-containers/Cargo.toml")).toEqual(DAEMON);
  });
  test.each(["doze-containers-policy", "doze-dockerapi"])("%s is in the daemon, so the daemon's jobs run", (crate) => {
    expect(ran(`crates/${crate}/src/lib.rs`)).toEqual(DAEMON);
  });
  test("doze-ext4 is in the daemon and makes the guest tests' disks", () => {
    expect(ran("crates/doze-ext4/src/lib.rs")).toEqual(["check", "macos-check", "macos-assets", "containers-guest-root", "weight-containers"]);
  });
  test("doze-guest: the checks, the agent's build and size line, and the guest tests; not the daemon's weight", () => {
    const want: Job[] = ["check", "macos-check", "containers-kernel", "containers-guest-root"];
    expect(ran("crates/doze-guest/src/main.rs")).toEqual(want);
    expect(ran("crates/doze-guest/seccomp/default.json")).toEqual(want);
    expect(decide(WS, { files: ["crates/doze-guest/src/main.rs"] }).crates).toEqual(["doze-containers", "doze-guest"]);
  });
  test("doze-compose is in no program: the checks alone", () => {
    expect(ran("crates/doze-compose/src/lib.rs")).toEqual(CHECKS);
  });
  test("a file of a kind nobody listed is source", () => {
    expect(place(WS, "crates/doze-guest/build.rs")).toEqual({ kind: "source", crate: "doze-guest" });
    expect(place(WS, "crates/doze-containers/assets/new/file")).toEqual({ kind: "source", crate: "doze-containers" });
  });
});

describe("a crate's tests", () => {
  test("reach that crate's checks and no built program", () => {
    expect(ran("crates/doze-containers-policy/tests/properties.rs")).toEqual(CHECKS);
    expect(ran("crates/doze-containers/proptest-regressions/state.txt")).toEqual(CHECKS);
    expect(ran("crates/doze-dockerapi/examples/serve.rs")).toEqual(CHECKS);
    expect(decide(WS, { files: ["crates/doze-dockerapi/tests/requests.rs"] }).crates).toEqual(["doze-dockerapi"]);
  });
  test("doze-guest's tests are what the guest tests run", () => {
    expect(ran("crates/doze-guest/tests/linux/volumes.rs")).toEqual([...CHECKS, "containers-guest-root"]);
    expect(ran("crates/doze-guest/tests/net-oracle/net-golden/a.json")).toEqual([...CHECKS, "containers-guest-root"]);
  });
  test("doze-ext4's mkdisk example makes the guest tests' disks", () => {
    expect(ran("crates/doze-ext4/examples/mkdisk.rs")).toEqual([...CHECKS, "containers-guest-root"]);
  });
  test("a cfg(test) module under src is source: no guessing", () => {
    expect(ran("crates/doze-containers/src/tests/life.rs")).toEqual(DAEMON);
  });
});

describe("files only some jobs read", () => {
  test("the kernel's configuration: the kernel job alone", () => {
    expect(ran("crates/doze-containers/assets/kernel/engine.config", "crates/doze-containers/assets/kernel/config.lock")).toEqual(["containers-kernel"]);
  });
  test("the VM helper: the macOS assets alone", () => {
    expect(ran("crates/doze-containers/vmm/vmm.swift")).toEqual(["macos-assets"]);
    expect(ran("crates/doze-containers/vmm/ent.plist")).toEqual(["macos-assets"]);
  });
  test("the guest tests' script: the guest tests alone", () => {
    expect(ran("spikes/e0-containers/guest-boot/test-linux.sh")).toEqual(["containers-guest-root"]);
  });
  test("the hooks: the checks, where an xtask test runs them", () => {
    expect(ran(".githooks/pre-push")).toEqual(CHECKS);
  });
  test("the compatibility page, its notes and its generator: the check, which runs the generator", () => {
    expect(ran("tools/compat/generate.ts")).toEqual(["check"]);
    expect(ran("docs/port/containers/compatibility-notes.toml", "docs/port/containers/COMPATIBILITY.md")).toEqual(["check"]);
    expect(ran("docs/port/containers/STATUS.md")).toEqual([]);
  });
  test("reasons add up across files", () => {
    const p = decide(WS, { files: ["crates/doze-containers/assets/kernel/run.config", "crates/doze-guest/src/main.rs", "docs/x.md"] });
    expect(p.jobs["containers-kernel"].why).toContain("the kernel's configuration changed");
    expect(p.jobs["containers-kernel"].why).toContain("built from doze-guest");
    expect(p.jobs["weight-containers"]).toEqual({ run: false, why: "nothing it builds or tests changed" });
  });
});

test("the diff does not follow renames: a moved file counts at its old path too", () => {
  expect(DIFF).toContain("--no-renames");
});

describe("macOS on pull requests (MACOS_ON_PRS)", () => {
  const daemon = "crates/doze-containers/src/main.rs";
  test("off: a pull request and the merge queue hold the macOS jobs back and say what they would have run", () => {
    expect(MACOS_ON_PRS).toBe(false);
    for (const event of ["pull_request", "merge_group"]) {
      const p = decide(WS, { files: [daemon], event, full: event === "merge_group" ? "the merge queue" : undefined });
      expect(p.macosHeld).toEqual([...MACOS_JOBS]);
      for (const j of MACOS_JOBS) {
        expect(p.jobs[j].run).toBe(false);
        expect(p.jobs[j].why).toStartWith(MACOS_OFF);
      }
      expect(p.jobs.check.run).toBe(true);
    }
  });
  test("only the macOS jobs the change would run are held", () => {
    expect(decide(WS, { files: ["crates/doze-compose/src/lib.rs"], event: "pull_request" }).macosHeld).toEqual(["macos-check"]);
    expect(decide(WS, { files: ["docs/x.md"], event: "pull_request" }).macosHeld).toEqual([]);
  });
  test("the nightly run, a run by hand and no event run them", () => {
    for (const event of ["schedule", "workflow_dispatch", undefined]) {
      const p = decide(WS, { files: [], full: "full", event });
      expect(p.macosHeld).toEqual([]);
      expect(MACOS_JOBS.every((j) => p.jobs[j].run)).toBe(true);
    }
  });
  test("on: a pull request runs them again", () => {
    const p = decide(WS, { files: [daemon], event: "pull_request", macosOnPrs: true });
    expect(p.macosHeld).toEqual([]);
    expect(p.jobs["macos-assets"].run).toBe(true);
  });
});
