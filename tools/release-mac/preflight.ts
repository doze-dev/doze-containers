// What must be true before the Mac builds, and before it uploads. The rules are functions of facts, so that each refusal
// has a test; `gather` reads the facts from git.
import { existsSync, readFileSync } from "node:fs";
import { join } from "node:path";

export type Facts = {
  platform: string;
  /** `git status --porcelain`: anything uncommitted or untracked. */
  status: string;
  head: string;
  /** The commit the tag names here, and on GitHub. */
  localTag?: string;
  remoteTag?: string;
  onMain: boolean;
  /** `cargo xtask mac-check --all` passed on this very tree, in this checkout. */
  macChecked: boolean;
  /** `remote.origin.url`. */
  origin: string;
};

export type Ask = { tag: string; repository: string; dryRun: boolean; upload: boolean };

const short = (commit?: string) => commit?.slice(0, 12) ?? "nothing";

/** Why the Mac may not build; empty when it may. */
export function refusals(f: Facts, ask: Ask): string[] {
  const out: string[] = [];
  if (f.platform !== "darwin-arm64") out.push(`this is ${f.platform}: the macOS files are built on an Apple-silicon Mac`);
  if (f.status.trim() !== "") out.push(`the tree is not clean: commit or remove these first\n${f.status.trimEnd()}`);
  if (ask.dryRun) {
    if (ask.upload) out.push("--dry-run and --upload do not go together: a dry run is never released");
    return out;
  }
  if (!new RegExp(`github\\.com[:/]${ask.repository}(\\.git)?/?$`).test(f.origin)) out.push(`origin is ${f.origin}, not ${ask.repository} on GitHub`);
  if (!f.localTag) out.push(`there is no tag ${ask.tag} here: git fetch origin --tags (or, for a build that no release needs yet, --dry-run)`);
  else {
    if (f.head !== f.localTag) out.push(`HEAD is ${short(f.head)}, and ${ask.tag} names ${short(f.localTag)}: git switch --detach ${ask.tag}`);
    if (f.remoteTag && f.remoteTag !== f.localTag) out.push(`${ask.tag} names ${short(f.localTag)} here and ${short(f.remoteTag)} on GitHub: the tag was moved, so find out why before anything is built`);
  }
  if (!f.onMain) out.push(`${short(f.head)} is not on origin/main: a release is cut from a commit on main`);
  if (ask.upload && !f.macChecked) out.push("the whole Mac check has not passed on this commit, and no CI job runs it: cargo xtask mac-check --all, in this checkout");
  if (ask.upload && !f.remoteTag) out.push(`${ask.tag} is not on GitHub yet: git push origin ${ask.tag}`);
  return out;
}

/** Whether the stamp file mac-check writes says `all` for this tree. Its last line for a tree counts, as in
 * .githooks/pre-push: a line is the tree, then what was run. */
export function macChecked(stamps: string, tree: string): boolean {
  const last = stamps.split("\n").findLast((l) => tree !== "" && l.startsWith(`${tree} `));
  return last?.trim().split(" ").slice(1).includes("all") ?? false;
}

/** Runs git and gives what it printed; nothing when it failed. */
export function git(repo: string, ...args: string[]): string | undefined {
  const r = Bun.spawnSync(["git", "-C", repo, ...args], { stdout: "pipe", stderr: "pipe" });
  return r.exitCode === 0 ? r.stdout.toString().trimEnd() : undefined;
}

export function gather(repo: string, ask: Ask): Facts {
  const head = git(repo, "rev-parse", "HEAD") ?? "";
  let remoteTag: string | undefined;
  if (!ask.dryRun) {
    if (git(repo, "fetch", "--quiet", "origin", "+refs/heads/main:refs/remotes/origin/main") === undefined) throw new Error("git fetch origin main failed: whether the commit is on main cannot be known");
    const refs = git(repo, "ls-remote", "origin", `refs/tags/${ask.tag}`, `refs/tags/${ask.tag}^{}`);
    if (refs === undefined) throw new Error("git ls-remote origin failed: what the tag names on GitHub cannot be known");
    // An annotated tag has two lines; the peeled one (^{}) is the commit.
    const lines = refs.split("\n").filter(Boolean).map((l) => l.split("\t"));
    remoteTag = (lines.find(([, ref]) => ref.endsWith("^{}")) ?? lines[0])?.[0];
  }
  const stamps = join(git(repo, "rev-parse", "--absolute-git-dir") ?? "", "doze-mac-ok");
  return {
    platform: `${process.platform}-${process.arch}`,
    status: git(repo, "status", "--porcelain") ?? "git status failed",
    head,
    localTag: git(repo, "rev-parse", "--verify", "--quiet", `refs/tags/${ask.tag}^{commit}`),
    remoteTag,
    onMain: git(repo, "merge-base", "--is-ancestor", head, "refs/remotes/origin/main") !== undefined,
    macChecked: existsSync(stamps) && macChecked(readFileSync(stamps, "utf8"), git(repo, "rev-parse", "HEAD^{tree}") ?? ""),
    origin: git(repo, "remote", "get-url", "origin") ?? "",
  };
}

/** The build's environment: a list of what goes in, not of what stays out, so that nothing set in the owner's shell (a
 * signing identity, a GitHub token, RUSTFLAGS, SDKROOT) reaches a released file. A home and a cargo home of the
 * build's own, so no cargo configuration of the owner's does either, and no path of theirs ends up in a program. */
export function buildEnv(parent: Record<string, string | undefined>, work: string, extra: Record<string, string>): Record<string, string> {
  const home = parent.HOME ?? "";
  return {
    PATH: `${home}/.cargo/bin:/usr/bin:/bin:/usr/sbin:/sbin`,
    HOME: `${work}/home`,
    CARGO_HOME: `${work}/cargo`,
    RUSTUP_HOME: parent.RUSTUP_HOME ?? `${home}/.rustup`,
    TMPDIR: parent.TMPDIR ?? "/tmp",
    LANG: "en_US.UTF-8",
    USER: "doze",
    LOGNAME: "doze",
    CARGO_TERM_COLOR: "always",
    CARGO_BUILD_JOBS: parent.CARGO_BUILD_JOBS ?? "4",
    RUST_TEST_THREADS: parent.RUST_TEST_THREADS ?? "4",
    ...extra,
  };
}
