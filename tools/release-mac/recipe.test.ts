// What is this repository's own: its recipe, the look inside the macOS tarball (packaging/release/verify-mac.sh), and
// that engine-release.yml publishes nothing the check did not pass.
import { describe, expect, test } from "bun:test";
import { mkdirSync, readFileSync, symlinkSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { COMMIT, temp } from "./fake";
import { sha256 } from "./manifest";
import { recipe, relist } from "./recipe";

const root = resolve(import.meta.dir, "../..");

test("the tags it releases, and the file each has", () => {
  expect(recipe.version("engine/v0.1.11")).toBe("0.1.11");
  for (const t of ["v0.1.11", "engine/v0.1", "engine/v0.1.11-rc1", "x/engine/v0.1.11", "engine/v0.1.11\n"]) expect(recipe.version(t)).toBeUndefined();
  expect(recipe.files("0.1.11")).toEqual(["doze-containers-0.1.11-darwin-arm64.tar.gz"]);
  expect(recipe.version(recipe.tag(recipe.treeVersion(root)))).toBe(recipe.treeVersion(root));
});

test("the programs are signed as xtask signs them", () => {
  const xtask = readFileSync(join(root, "xtask/src/containers_parts.rs"), "utf8");
  const recipes = readFileSync(join(import.meta.dir, "recipe.ts"), "utf8");
  for (const [ours, theirs] of [["VMM", "HELPER_ID"], ["DAEMON", "DAEMON_ID"], ["DZC", "DZC_ID"]]) {
    const id = new RegExp(`^const ${ours} = "(.*)";$`, "m").exec(recipes)?.[1];
    expect(xtask).toContain(`const ${theirs}: &str = "${id}";`);
  }
});

test("a program signed again gets its new size and sha256 in the set's manifest, and nothing else changes", () => {
  const dir = temp();
  const old = "0".repeat(64);
  const text = (vmm: string) => `{\n  "format": 1,\n  "files": {\n    "Image": {"bytes": 1, "sha256": "${old}"},\n    "doze-vmm": ${vmm}\n  }\n}\n`;
  writeFileSync(join(dir, "manifest.json"), text(`{"bytes": 1, "sha256": "${old}"}`));
  writeFileSync(join(dir, "doze-vmm"), "signed");
  relist(dir, ["doze-vmm"]);
  expect(readFileSync(join(dir, "manifest.json"), "utf8")).toBe(text(`{"bytes": 6, "sha256": "${sha256("signed")}"}`));
  expect(() => relist(dir, ["doze-containerd"])).toThrow("has no line for doze-containerd");
});

// Naming the team in recipe.ts and changing these is one pull request: they go out with the release.
test.each(["packaging/darwin/README.md", "docs/running.md", "docs/security.md", "docs/releasing.md", ".github/workflows/engine-release.yml"])("%s says the programs are not notarised, for as long as that is so", (file) => {
  expect(/not\s+notarised/.test(readFileSync(join(root, file), "utf8"))).toBe(!recipe.team);
});

describe("verify-mac.sh", () => {
  /** A tarball with the release's layout: small files, and a manifest that is true of them. */
  function tarball(change: (files: Record<string, string>) => void = () => {}, after: (top: string) => void = () => {}) {
    const dir = temp();
    const set: Record<string, string> = { "doze-containerd": "d", "doze-vmm": "v", Image: "kernel", "initramfs.cpio": "i" };
    const listed = Object.entries(set).map(([n, t]) => `    "${n}": {"bytes": ${t.length}, "sha256": "${sha256(t)}"}`);
    const manifest = `{\n  "format": 1,\n  "engine": "1.2.3",\n  "commit": "${COMMIT}",\n  "dirty": false,\n  "guest_proto": 2,\n  "kernel": {"version": "6.1", "source_sha256": "${"0".repeat(64)}", "inputs_sha256": "${"0".repeat(64)}"},\n  "files": {\n${listed.join(",\n")}\n  }\n}\n`;
    const files: Record<string, string> = { LICENSE: "l", NOTICE: "n", "README.md": "r", "bin/dzc": "z", "libexec/doze-containers/manifest.json": manifest };
    for (const [n, t] of Object.entries(set)) files[`libexec/doze-containers/${n}`] = t;
    change(files);
    const top = join(dir, "doze-containers");
    for (const [n, t] of Object.entries(files)) {
      mkdirSync(dirname(join(top, n)), { recursive: true });
      writeFileSync(join(top, n), t);
    }
    after(top);
    writeFileSync(join(dir, "Image"), "kernel");
    const out = join(dir, "t.tar.gz");
    const r = Bun.spawnSync(["tar", "-C", dir, "-czf", out, "doze-containers"], { env: { ...process.env, COPYFILE_DISABLE: "1" } });
    if (r.exitCode !== 0) throw new Error("tar failed");
    return { out, kernel: join(dir, "Image") };
  }
  const run = (t: { out: string; kernel: string }, version = "1.2.3", commit = COMMIT) => {
    const r = Bun.spawnSync(["sh", join(root, "packaging/release/verify-mac.sh"), t.out, version, commit, t.kernel], { stdout: "pipe", stderr: "pipe" });
    return { code: r.exitCode, said: r.stdout.toString() + r.stderr.toString() };
  };
  test("takes a whole tarball with this run's kernel", () => expect(run(tarball())).toMatchObject({ code: 0 }));
  test("refuses another kernel, and says what to type", () => {
    const t = tarball();
    writeFileSync(t.kernel, "KERNEL");
    expect(run(t)).toMatchObject({ code: 1, said: expect.stringContaining("just release-mac engine/v1.2.3 --rebuild --upload") });
  });
  test("refuses no kernel to compare with", () => expect(run({ ...tarball(), kernel: "" })).toMatchObject({ code: 1, said: expect.stringContaining("is not here to compare with") }));
  test("refuses a program that is not its manifest's", () => expect(run(tarball((f) => void (f["libexec/doze-containers/doze-vmm"] = "V")))).toMatchObject({ code: 1, said: expect.stringContaining("doze-vmm's sha256") }));
  test("refuses another version or commit, and a tree with changes", () => {
    expect(run(tarball(), "1.2.4").code).toBe(1);
    expect(run(tarball(), "1.2.3", "2".repeat(40)).code).toBe(1);
    const m = "libexec/doze-containers/manifest.json";
    expect(run(tarball((f) => void (f[m] = f[m].replace('"dirty": false', '"dirty": true')))).said).toContain("clean tree");
  });
  test("refuses a file too many, one too few, and a link in place of one", () => {
    expect(run(tarball((f) => void (f["bin/extra"] = "x"))).said).toContain("bin/extra");
    expect(run(tarball((f) => void delete f.NOTICE)).code).toBe(1);
    expect(run(tarball((f) => void delete f["bin/dzc"], (top) => { mkdirSync(join(top, "bin"), { recursive: true }); symlinkSync("/etc/passwd", join(top, "bin/dzc")); })).said).toContain("holds a link");
  });
});

describe("engine-release.yml", () => {
  type Step = { run?: string; uses?: string; with?: Record<string, string>; env?: Record<string, string> };
  type Job = { "runs-on": string; needs?: string | string[]; if?: string; permissions?: Record<string, string>; steps: Step[] };
  const jobs = (Bun.YAML.parse(readFileSync(join(root, ".github/workflows", recipe.workflow), "utf8")) as { jobs: Record<string, Job> }).jobs;
  const needs = (j: string): string[] => [jobs[j].needs ?? []].flat();
  const before = (j: string): Set<string> => new Set(needs(j).flatMap((n) => [n, ...before(n)]));
  const runs = (j: string) => jobs[j].steps.map((s) => s.run ?? "").join("\n");

  test("asks for no Mac runner", () => expect(Object.values(jobs).filter((j) => /macos/.test(j["runs-on"]))).toEqual([]));
  test("checks the Mac's files in a real run, and everything public comes after", () => {
    expect(runs("mac-files")).toContain("tools/release-mac/check.ts");
    expect(runs("mac-files")).toContain("packaging/release/verify-mac.sh");
    expect(jobs["mac-files"].if).toBe("needs.plan.outputs.dry_run != 'true'");
    for (const j of ["publish", "tap"]) {
      expect([...before(j)]).toContain("mac-files");
      expect(jobs[j].if).toBe("needs.plan.outputs.dry_run != 'true'");
    }
  });
  test("goes on without them only in a dry run", () => {
    expect(jobs.assemble.if).toContain("needs.mac-files.result == 'success' || (needs.plan.outputs.dry_run == 'true' && needs.mac-files.result == 'skipped')");
  });
  test("only the check and the publishing may write, and only publish.ts publishes", () => {
    expect(Object.keys(jobs).filter((j) => jobs[j].permissions?.contents === "write").sort()).toEqual(["mac-files", "publish"]);
    expect(runs("publish")).toContain("tools/release-mac/publish.ts release");
    for (const j of Object.keys(jobs)) expect(runs(j)).not.toMatch(/gh release (create|upload|edit)/);
  });
});
