// The planner's assumptions, checked against the repository as it is. A failure here means a rule in rules.ts no longer
// tells the truth: fix the rule (or the code), not the test.
import { describe, expect, test } from "bun:test";
import { existsSync, readdirSync, readFileSync, statSync } from "node:fs";
import { dirname, join, relative, resolve } from "node:path";
import { place } from "./decide";
import { workspace } from "./graph";
import { BUILDS, GUEST_ROOT_CRATES, JOBS, MAC_CHECKS, SCOPED } from "./rules";

const root = resolve(import.meta.dir, "../..");
const read = (path: string) => readFileSync(join(root, path), "utf8");

function manifests(): Map<string, string> {
  const out = new Map<string, string>();
  for (const d of readdirSync(join(root, "crates"))) if (existsSync(join(root, "crates", d, "Cargo.toml"))) out.set(`crates/${d}`, read(`crates/${d}/Cargo.toml`));
  out.set("xtask", read("xtask/Cargo.toml"));
  return out;
}
const WS = workspace(manifests());

function rustFiles(dir: string, out: string[] = []): string[] {
  for (const name of readdirSync(dir)) {
    const p = join(dir, name);
    if (statSync(p).isDirectory()) rustFiles(p, out);
    else if (name.endsWith(".rs")) out.push(p);
  }
  return out;
}

describe("the rules name what exists", () => {
  test("every crate a rule names is a member", () => {
    for (const c of [...BUILDS.map((b) => b.crate), ...GUEST_ROOT_CRATES]) expect(WS.dirs.has(c)).toBe(true);
  });
  test("every scoped path exists", () => {
    for (const p of ["crates/doze-containers/assets/kernel", "crates/doze-containers/vmm", "spikes/e0-containers/guest-boot/test-linux.sh", ".githooks", "tools/compat/generate.ts", "docs/port/containers/compatibility-notes.toml", "docs/port/containers/COMPATIBILITY.md"]) expect(existsSync(join(root, p))).toBe(true);
    for (const r of SCOPED) for (const j of r.jobs) expect([...JOBS, ...MAC_CHECKS]).toContain(j);
  });
  test("the workspace's members are crates/* and xtask", () => {
    expect((Bun.TOML.parse(read("Cargo.toml")) as { workspace: { members: string[] } }).workspace.members).toEqual(["crates/*", "xtask"]);
  });
});

describe("ci.yml and the plan agree", () => {
  const ci = Bun.YAML.parse(read(".github/workflows/ci.yml")) as { jobs: Record<string, { needs?: string | string[]; if?: string; "continue-on-error"?: boolean; outputs?: Record<string, string>; "runs-on": string; strategy?: unknown }> };
  const needs = (job: string) => [ci.jobs[job].needs ?? []].flat();
  test("every planned job is in ci.yml, needs the plan and runs only when the plan says so", () => {
    for (const j of JOBS) {
      expect(ci.jobs[j]).toBeDefined();
      expect(needs(j)).toEqual(["plan"]);
      expect(ci.jobs[j].if).toBe(`needs.plan.outputs.run_${j.replaceAll("-", "_")} == 'true'`);
      expect(ci.jobs.plan.outputs?.[`run_${j.replaceAll("-", "_")}`]).toBe(`\${{ steps.plan.outputs.run_${j.replaceAll("-", "_")} }}`);
    }
  });
  test("no job runs on macOS: that is `cargo xtask mac-check`, on a Mac", () => {
    for (const [name, j] of Object.entries(ci.jobs)) expect(`${name} ${JSON.stringify([j["runs-on"], j.strategy])}`).not.toMatch(/macos|darwin/i);
  });
  test("every other job is one the planner knows of", () => {
    expect(Object.keys(ci.jobs).sort()).toEqual([...JOBS, "gate", "plan", "all-green"].sort());
  });
  test("every needs names a job, and every output an if reads is one that job declares", () => {
    for (const [name, job] of Object.entries(ci.jobs)) {
      for (const n of needs(name)) expect(Object.keys(ci.jobs)).toContain(n);
      for (const m of (job.if ?? "").matchAll(/needs\.([\w-]+)\.outputs\.(\w+)/g)) {
        expect(needs(name)).toContain(m[1]);
        expect(Object.keys(ci.jobs[m[1]].outputs ?? {})).toContain(m[2]);
      }
    }
  });
  test("all-green always runs and waits for every gating job", () => {
    expect(ci.jobs["all-green"].if).toBe("always()");
    const gating = JOBS.filter((j) => !ci.jobs[j]["continue-on-error"]);
    expect(needs("all-green").sort()).toEqual(["gate", "plan", ...gating].sort());
  });
});

describe("no crate reads outside the files its rule covers", () => {
  const files = [...WS.dirs].filter(([name]) => name !== "xtask").flatMap(([name, dir]) => rustFiles(join(root, dir)).map((f) => ({ name, dir, file: f })));
  test("every include_str!, include_bytes! and include! stays in its own crate's source or tests", () => {
    const bad: string[] = [];
    for (const { name, file } of files)
      for (const m of readFileSync(file, "utf8").matchAll(/include(?:_str|_bytes)?!\(\s*"([^"]+)"/g)) {
        const target = relative(root, resolve(dirname(file), m[1]));
        const p = place(WS, target);
        if (!((p.kind === "source" || p.kind === "tests") && p.crate === name)) bad.push(`${relative(root, file)} includes ${target}`);
      }
    expect(bad).toEqual([]);
  });
  test("no crate builds a path that climbs out of its own folder", () => {
    const bad = files.filter(({ file }) => readFileSync(file, "utf8").split("\n").some((l) => l.includes("CARGO_MANIFEST_DIR") && l.includes('..')));
    expect(bad.map((b) => relative(root, b.file))).toEqual([]);
  });
  test("no crate has a build script (it could read anything)", () => {
    expect([...WS.dirs.values()].filter((d) => existsSync(join(root, d, "build.rs")))).toEqual([]);
  });
});

// Where cargo is at hand (a developer's machine, the `check` job), the graph read from the manifests is cargo's own.
// The `plan` job has no toolchain and sets CI_PLAN_NO_CARGO.
const noCargo = !!process.env.CI_PLAN_NO_CARGO || !Bun.which("cargo");
test.skipIf(noCargo)("the graph is cargo metadata's", () => {
  const r = Bun.spawnSync(["cargo", "metadata", "--format-version", "1", "--locked", "--offline"], { cwd: root, stdout: "pipe", stderr: "pipe" });
  if (r.exitCode !== 0) throw new Error(`cargo metadata: ${r.stderr.toString()}`);
  const meta = JSON.parse(r.stdout.toString()) as {
    packages: { id: string; name: string }[];
    workspace_members: string[];
    resolve: { nodes: { id: string; deps: { pkg: string; dep_kinds: { kind: string | null }[] }[] }[] };
  };
  const names = new Map(meta.packages.map((p) => [p.id, p.name]));
  const members = new Set(meta.workspace_members);
  expect([...members].map((id) => names.get(id)).sort()).toEqual([...WS.dirs.keys()].sort());
  for (const node of meta.resolve.nodes.filter((n) => members.has(n.id))) {
    const name = names.get(node.id) ?? "";
    const of = (dev: boolean) => node.deps.filter((d) => members.has(d.pkg) && d.dep_kinds.some((k) => (k.kind === "dev") === dev)).map((d) => names.get(d.pkg)).sort();
    expect({ name, builds: [...(WS.builds.get(name) ?? [])].sort() }).toEqual({ name, builds: of(false) });
    expect({ name, dev: [...(WS.dev.get(name) ?? [])].sort() }).toEqual({ name, dev: of(true) });
  }
});
