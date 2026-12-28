// What the Mac says about the files it built: `mac-build.json`, written by release-mac.ts, read by check.ts. One file
// for both sides, so that the writer and the checker cannot disagree about its shape.
//
// This folder is the same in doze-containers, doze-cloud and doze-broker, apart from recipe.ts, its test and the justfile
// line that runs it. Change it in one, then copy it to the others. doze has an older copy, from before apple.ts.
import { createHash } from "node:crypto";
import { existsSync, readFileSync, statSync, writeFileSync } from "node:fs";
import { join } from "node:path";

export const MANIFEST = "mac-build.json";
export const SIGNATURE = "mac-build.json.sig";
export const TARGET = "aarch64-apple-darwin";
/** What `builtOn` says: a person's own Mac, so no machine of GitHub's can vouch for the file. */
export const BUILT_ON = "the owner's Mac";

export type Entry = { name: string; bytes: number; sha256: string };
export type Check = { name: string; result: "passed"; seconds: number };
export type MacBuild = {
  format: 1;
  repository: string;
  tag: string;
  version: string;
  commit: string;
  /** Built with --dry-run: from a commit no tag names, so never for a release. */
  dryRun: boolean;
  builtOn: typeof BUILT_ON;
  builtAt: string;
  target: typeof TARGET;
  tools: Record<string, string>;
  checks: Check[];
  /** Signed with a Developer ID, by this team; ad hoc without it. `submission`: what Apple's notary calls the programs
   * it was sent. `accepted`: when its yes to them was read. */
  apple?: { team: string; submission?: string; accepted?: string };
  files: Entry[];
};

/** What a release of `tag` at `commit` must carry. With a team: signed by it and notarised. */
export type Expected = { repository: string; tag: string; version: string; commit: string; files: string[]; checks: string[]; team?: string };

export const sha256 = (bytes: Uint8Array | string) => createHash("sha256").update(bytes).digest("hex");

export function entry(dir: string, name: string): Entry {
  const path = join(dir, name);
  return { name, bytes: statSync(path).size, sha256: sha256(readFileSync(path)) };
}

/** Writes the manifest into `dir`, and gives it back. */
export function write(dir: string, m: MacBuild): MacBuild {
  writeFileSync(join(dir, MANIFEST), `${JSON.stringify(m, null, 2)}\n`);
  return m;
}

const record = (v: unknown): v is Record<string, unknown> => typeof v === "object" && v !== null && !Array.isArray(v);

/** The manifest, or why the text is not one. A file name is a plain name: it becomes a path on the checker's disk. */
export function parse(text: string): MacBuild {
  let v: unknown;
  try {
    v = JSON.parse(text);
  } catch {
    throw new Error(`${MANIFEST} is not JSON`);
  }
  const bad = (what: string) => new Error(`${MANIFEST}: ${what}`);
  if (!record(v)) throw bad("not an object");
  if (v.format !== 1) throw bad(`format ${JSON.stringify(v.format)}, not 1`);
  for (const key of ["repository", "tag", "version", "commit", "builtOn", "builtAt", "target"]) if (typeof v[key] !== "string") throw bad(`no "${key}"`);
  if (typeof v.dryRun !== "boolean") throw bad('no "dryRun"');
  if (!record(v.tools)) throw bad('no "tools"');
  if (!Array.isArray(v.checks) || !v.checks.every((c) => record(c) && typeof c.name === "string" && typeof c.result === "string")) throw bad('"checks" is not a list of checks');
  const apple = v.apple;
  if (apple !== undefined && (!record(apple) || typeof apple.team !== "string" || ["submission", "accepted"].some((k) => apple[k] !== undefined && typeof apple[k] !== "string"))) throw bad('"apple" does not name a team');
  if (!Array.isArray(v.files)) throw bad('"files" is not a list');
  for (const f of v.files) {
    if (!record(f) || typeof f.name !== "string" || !/^[A-Za-z0-9][A-Za-z0-9._-]*$/.test(f.name)) throw bad(`a file's name is not a plain name: ${JSON.stringify(record(f) ? f.name : f)}`);
    if (!Number.isSafeInteger(f.bytes) || (f.bytes as number) <= 0) throw bad(`${f.name} has no size`);
    if (typeof f.sha256 !== "string" || !/^[0-9a-f]{64}$/.test(f.sha256)) throw bad(`${f.name} has no sha256`);
  }
  return v as MacBuild;
}

/** Why this manifest is not the one the release needs; empty when it is. */
export function mismatches(m: MacBuild, want: Expected): string[] {
  const out: string[] = [];
  for (const key of ["repository", "tag", "version", "commit"] as const) if (m[key] !== want[key]) out.push(`it says ${key} ${m[key]}, and this release is ${want[key]}`);
  if (m.dryRun) out.push("it was a dry run (--dry-run), which is never released");
  if (m.target !== TARGET) out.push(`it was built for ${m.target}, not ${TARGET}`);
  const names = m.files.map((f) => f.name);
  if (new Set(names).size !== names.length) out.push("it names a file twice");
  for (const f of want.files) if (!names.includes(f)) out.push(`it does not name ${f}`);
  for (const f of names) if (!want.files.includes(f)) out.push(`it names ${f}, which is not one of this release's macOS files`);
  for (const c of want.checks) if (!m.checks.some((d) => d.name === c && d.result === "passed")) out.push(`it does not say the check "${c}" passed`);
  if (want.team) {
    if (!m.apple) out.push(`its programs are signed ad hoc, and this release's are signed by team ${want.team}`);
    else if (m.apple.team !== want.team) out.push(`its programs are signed by team ${m.apple.team}, not ${want.team}`);
    else if (!m.apple.submission || !m.apple.accepted) out.push("Apple has not accepted its programs (they are not notarised)");
  }
  return out;
}

/** Why the files in `dir` are not the ones the manifest names; empty when they are. */
export function differences(m: MacBuild, dir: string): string[] {
  const out: string[] = [];
  for (const f of m.files) {
    if (!existsSync(join(dir, f.name))) {
      out.push(`${f.name} is missing`);
      continue;
    }
    const is = entry(dir, f.name);
    if (is.bytes !== f.bytes) out.push(`${f.name} is ${is.bytes} bytes, and ${MANIFEST} says ${f.bytes}`);
    else if (is.sha256 !== f.sha256) out.push(`${f.name} has sha256 ${is.sha256}, and ${MANIFEST} says ${f.sha256}`);
  }
  return out;
}
