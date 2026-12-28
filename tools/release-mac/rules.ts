// What a repository's recipe.ts says: which files its release takes from the Mac, how the Mac makes them, and what must
// have passed. check.ts reads the rules on a Linux runner; release-mac.ts runs `build` on the Mac.
import { mkdirSync } from "node:fs";
import type { Signer } from "./apple";
import type { Check } from "./manifest";

/** A program that is one of the files or inside one, the newest macOS it may ask for, and what its signature must say: a
 * fixed identifier, and the entitlements it has (none, if they are not named). */
export type Program = { name: string; bytes: Uint8Array; newestMacos: string; identifier: string; entitlements?: string[] };

export type Rules = {
  repository: string;
  /** The workflow the tag starts, by its file. */
  workflow: string;
  /** The version a tag names; nothing for a tag this repository does not release. */
  version(tag: string): string | undefined;
  /** The version the tree builds: a dry run's, which no tag names. */
  treeVersion(repo: string): string;
  /** The release tag of a version: what a dry run writes in its manifest. */
  tag(version: string): string;
  files(version: string): string[];
  /** The checks mac-build.json must list as passed. release-mac.ts fails if its build did not run one. */
  checks: string[];
  programs(dir: string, version: string): Program[];
  /** The owner's Apple team. Once a recipe names it, an upload is signed with its Developer ID and notarised, and the
   * release workflow refuses anything else. Until then a release is signed ad hoc. */
  team?: string;
  /** The module whose rolling release this goes to: a version already in its index is refused before anything is built. */
  module?: string;
};

export type Recipe = Rules & {
  /** What the workflow's `env:` and its toolchain action set for the macOS job. */
  env: Record<string, string>;
  /** Rust targets the build needs beside this Mac's own. */
  targets: string[];
  build(b: Build): Promise<void>;
};

/** One build: a clean clone at the commit, a folder for the results, and commands run in the build's own environment. */
export class Build {
  readonly checks: Check[] = [];
  constructor(
    readonly src: string,
    readonly work: string,
    /** A place outside the temporary folders, for what cannot be in one (Homebrew); made on use, deleted after. */
    readonly beside: string,
    readonly out: string,
    readonly version: string,
    readonly commit: string,
    readonly tag: string,
    readonly env: Record<string, string>,
    private readonly signer: Signer,
  ) {}

  async run(cmd: string[], extra: Record<string, string> = {}): Promise<void> {
    console.log(`\n$ ${cmd.join(" ")}`);
    const p = Bun.spawn(cmd, { cwd: this.src, env: { ...this.env, ...extra }, stdin: "ignore", stdout: "inherit", stderr: "inherit" });
    const code = await p.exited;
    if (code !== 0) throw new Error(`\`${cmd.join(" ")}\` ended with ${code}`);
  }

  /** Signs a program the build made, before anything is packed or checked; `entitlements` is a file of the source's. Not in
   * the build's environment, which is told no identity: apple.ts says how. */
  sign(program: string, identifier: string, entitlements?: string): void {
    this.signer.sign(program, identifier, entitlements && `${this.src}/${entitlements}`);
    console.log(`signed ${identifier} ${this.signer.team ? `by team ${this.signer.team}` : "ad hoc"}`);
  }

  /** What a command printed. */
  read(cmd: string[]): string {
    const r = Bun.spawnSync(cmd, { cwd: this.src, env: this.env, stdout: "pipe", stderr: "pipe" });
    if (r.exitCode !== 0) throw new Error(`\`${cmd.join(" ")}\` ended with ${r.exitCode}: ${r.stderr.toString().trim()}`);
    return r.stdout.toString().trim();
  }

  /** A check the manifest lists, once it passed. */
  async check(name: string, what: () => Promise<void> | void): Promise<void> {
    const started = Date.now();
    await what();
    this.checks.push({ name, result: "passed", seconds: Math.round((Date.now() - started) / 1000) });
    console.log(`ok  ${name}`);
  }

  /** A folder of the build's own. */
  dir(name: string): string {
    const path = `${this.work}/${name}`;
    mkdirSync(path, { recursive: true });
    return path;
  }
}

/** One file out of a .tar.gz, by its path in it. */
export function fromTarball(tarball: string, path: string): Uint8Array {
  const r = Bun.spawnSync(["tar", "-xzOf", tarball, path], { stdout: "pipe", stderr: "pipe", maxBuffer: 1 << 30 });
  if (r.exitCode !== 0 || !r.stdout.length) throw new Error(`${tarball} has no ${path}`);
  return r.stdout;
}
