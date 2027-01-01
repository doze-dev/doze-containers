// doze-containers' macOS file: doze-containers-<v>-darwin-arm64.tar.gz, by the commands engine-release.yml's `macos` and
// `smoke-macos` jobs ran on GitHub's runners until 2026-12-24, in their order and with their flags.
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { userInfo } from "node:os";
import { join } from "node:path";
import { github } from "./github";
import { entry } from "./manifest";
import { type Build, fromTarball, type Recipe } from "./rules";

const REPOSITORY = "doze-dev/doze-containers";
const WORKFLOW = "engine-release.yml";
const tarball = (v: string) => `doze-containers-${v}-darwin-arm64.tar.gz`;
const ENGINE = "doze-containers/libexec/doze-containers";

// What xtask signs them as too (containers_parts.rs): recipe.test.ts holds the two together.
const VMM = "dev.doze.containers.vmm";
const DAEMON = "dev.doze.containers.daemon";
const DZC = "dev.doze.containers.dzc";

const SET = "the set is its manifest's, and within its size lines";
const SMOKE = "the tarball: its layout and manifest, the signatures, --version, the daemon and dzc answering (no VM)";
const FORMULA = "the Homebrew formula installs, and dzc is on the PATH";

export const recipe: Recipe = {
  repository: REPOSITORY,
  workflow: WORKFLOW,
  team: "Z9AK4CUVYU",
  version: (tag) => /^engine\/v(\d+\.\d+\.\d+)$/.exec(tag)?.[1],
  tag: (v) => `engine/v${v}`,
  treeVersion: (repo) => /^version = "(.*)"$/m.exec(readFileSync(join(repo, "crates/doze-containers/Cargo.toml"), "utf8"))?.[1] ?? "",
  files: (v) => [tarball(v)],
  checks: [SET, SMOKE, FORMULA],
  // 26.0 is what the releases built on GitHub's macOS 26 runners ask for; xtask's containers_parts.rs sets it.
  programs: (dir, v) => [
    { name: "doze-vmm", bytes: fromTarball(join(dir, tarball(v)), `${ENGINE}/doze-vmm`), newestMacos: "26.0", identifier: VMM, entitlements: ["com.apple.security.virtualization"] },
    { name: "doze-containerd", bytes: fromTarball(join(dir, tarball(v)), `${ENGINE}/doze-containerd`), newestMacos: "11.0", identifier: DAEMON },
    { name: "dzc", bytes: fromTarball(join(dir, tarball(v)), "doze-containers/bin/dzc"), newestMacos: "11.0", identifier: DZC },
  ],
  env: { RUSTFLAGS: "-D warnings", CARGO_PROFILE_DEV_DEBUG: "0", CARGO_PROFILE_TEST_DEBUG: "0", CARGO_INCREMENTAL: "0" },
  targets: ["aarch64-unknown-linux-musl"], // the agent in the VM

  async build(b) {
    await b.run(["sh", "packaging/release/check-version.sh", b.version]);
    await kernel(b);
    const set = join(b.work, "set");
    const dzc = join(b.work, "dzc");
    await b.run(["cargo", "xtask", "containers-assets", "--only", "kernel,agent,helper,daemon", "--out", set]);
    await b.run(["cargo", "xtask", "dzc", "--out", dzc]);
    // xtask signed them ad hoc: the build is told no identity. The sizes and hashes in the set's manifest are
    // those programs', so it is brought up to date before anything reads it.
    b.sign(join(set, "doze-vmm"), VMM, "crates/doze-containers/vmm/ent.plist");
    b.sign(join(set, "doze-containerd"), DAEMON);
    b.sign(dzc, DZC);
    relist(set, ["doze-vmm", "doze-containerd"]);
    await b.check(SET, () => b.run(["sh", "packaging/release/verify-set.sh", "darwin", set, b.version, b.commit]));
    await b.run(["sh", "packaging/release/darwin-tarball.sh", set, b.version, b.out, dzc]);
    const made = join(b.out, tarball(b.version));
    await b.check(SMOKE, () => b.run(["sh", "packaging/darwin/smoke.sh", made, b.version, b.commit]));
    await b.check(FORMULA, async () => {
      // A Homebrew of the test's own: the owner's is not touched, and their dzc stays theirs. Not in a temporary folder:
      // its sandbox lets a formula write there, and it refuses to install when that takes in Homebrew itself.
      const brew = join(b.beside, "brew");
      await b.run(["git", "clone", "--quiet", "--depth", "1", "https://github.com/Homebrew/brew", brew]);
      await b.run(["sh", "packaging/homebrew/smoke.sh", made, b.version, b.commit], {
        PATH: `${brew}/bin:${b.env.PATH}`,
        USER: userInfo().username, // Homebrew looks its user up, and stops on the build's made-up one
        LOGNAME: userInfo().username,
        HOMEBREW_CACHE: b.dir("brew-cache"),
        HOMEBREW_TEMP: b.dir("brew-temp"),
        HOMEBREW_LOGS: b.dir("brew-logs"),
      });
    });
  },
};

/** The set's manifest with the size and sha256 its files `names` have now. A line of it is a file (xtask's
 * containers_manifest.rs writes it, verify-set.sh reads it back). */
export function relist(set: string, names: string[]) {
  const path = join(set, "manifest.json");
  let text = readFileSync(path, "utf8");
  for (const name of names) {
    const line = new RegExp(`^(    "${name}": )\\{"bytes": \\d+, "sha256": "[0-9a-f]{64}"\\}`, "m");
    if (!line.test(text)) throw new Error(`${path} has no line for ${name}`);
    const { bytes, sha256 } = entry(set, name);
    text = text.replace(line, `$1{"bytes": ${bytes}, "sha256": "${sha256}"}`);
  }
  writeFileSync(path, text);
}

/** The VM's kernel, put where `containers-assets` looks for one it built before. This Mac does not build it (that takes
 * Docker): it is the one the tag's run built in its `kernel` job, or, when the kernel's inputs have not changed since,
 * the latest release's, which is the same file. The release workflow compares the tarball's kernel with its own, byte
 * for byte, so a wrong one is refused there. */
async function kernel(b: Build): Promise<void> {
  const into = join(b.src, "target/containers-assets");
  mkdirSync(into, { recursive: true });
  const hub = github(REPOSITORY);
  const run = (await hub.runs(WORKFLOW, b.tag)).find((r) => r.head_sha === b.commit);
  if (run) {
    // Asked with this shell's own `gh`; the build's environment holds no GitHub login.
    const got = Bun.spawnSync(["gh", "run", "download", String(run.id), "-R", REPOSITORY, "-n", "containers-kernel", "-D", into], { stdout: "inherit", stderr: "pipe" });
    if (got.exitCode === 0) return console.log(`the kernel: from ${run.html_url}`);
    console.log(`the kernel is not in ${run.html_url} yet (${got.stderr.toString().trim()}); looking at the latest release`);
  }
  const dir = mkdtempSync(join(b.work, "kernel."));
  const got = Bun.spawnSync(["gh", "release", "download", "-R", REPOSITORY, "-p", "doze-containers-*-darwin-arm64.tar.gz", "-D", dir], { stdout: "inherit", stderr: "pipe" });
  if (got.exitCode !== 0) throw new Error(`no kernel: the latest release's could not be fetched (${got.stderr.toString().trim()})`);
  const latest = join(dir, new Bun.Glob("*.tar.gz").scanSync(dir).next().value as string);
  const key = /"inputs_sha256": "([0-9a-f]{64})"/.exec(Buffer.from(fromTarball(latest, `${ENGINE}/manifest.json`)).toString())?.[1];
  if (!key) throw new Error("the latest release's manifest does not name its kernel's inputs");
  // containers-assets looks under the key of this tree's inputs. If they changed, it finds nothing there and stops at
  // the docker it cannot run (none is on the build's PATH).
  mkdirSync(join(into, `kernel-${key.slice(0, 16)}`), { recursive: true });
  await Bun.write(join(into, `kernel-${key.slice(0, 16)}`, "Image"), fromTarball(latest, `${ENGINE}/Image`));
  rmSync(dir, { recursive: true, force: true });
  console.log(`the kernel: the latest release's (inputs ${key.slice(0, 16)}). If containers-assets now asks for docker, the kernel's inputs changed: wait for the \`kernel\` job of the tag's run, then run this again`);
}
