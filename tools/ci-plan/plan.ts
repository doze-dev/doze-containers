// The CI plan: which jobs a change needs. ci.yml's `plan` job runs it; anyone can run it to see what CI will do:
//
//   bun tools/ci-plan/plan.ts                     what this branch changes against origin/main
//   bun tools/ci-plan/plan.ts --base A --head B   between two commits
//   bun tools/ci-plan/plan.ts --full "reason"     everything
//   --event pull_request|merge_group|...          as CI plans for that event (macOS jobs are held on the first two)
//   --mac-jobs                                    only the macOS jobs a pull request would leave to a Mac
//
// In CI it also writes the plan to $GITHUB_OUTPUT (`plan`, and `run_<job>` for each job) and a table to
// $GITHUB_STEP_SUMMARY.
import { resolve } from "node:path";
import { decide, type Plan } from "./decide";
import { type Workspace, workspace } from "./graph";

const root = resolve(import.meta.dir, "../..");

function git(...args: string[]): string {
  const r = Bun.spawnSync(["git", ...args], { cwd: root, stdout: "pipe", stderr: "pipe" });
  if (r.exitCode !== 0) throw new Error(`git ${args.join(" ")}: ${r.stderr.toString().trim()}`);
  return r.stdout.toString();
}
const at = (rev: string, path: string): string | undefined => {
  const r = Bun.spawnSync(["git", "show", `${rev}:${path}`], { cwd: root, stdout: "pipe", stderr: "pipe" });
  return r.exitCode === 0 ? r.stdout.toString() : undefined;
};

/** The members' manifests at a commit, by folder, from the root manifest's `members` (a trailing `/*` or a plain folder). */
export function manifestsAt(rev: string): Map<string, string> {
  const rootToml = Bun.TOML.parse(at(rev, "Cargo.toml") ?? "") as { workspace?: { members?: string[] } };
  const out = new Map<string, string>();
  for (const m of rootToml.workspace?.members ?? []) {
    const dirs = m.endsWith("/*") ? git("ls-tree", "-d", "--name-only", rev, `${m.slice(0, -2)}/`).split("\n").filter(Boolean) : [m];
    for (const d of dirs) {
      const text = at(rev, `${d}/Cargo.toml`);
      if (text) out.set(d, text);
    }
  }
  return out;
}

/** The files a change touches. `--no-renames`: a moved file is both its old path and its new one, so what read the old
 * path runs too. */
export const DIFF = ["diff", "--name-only", "--no-renames"];

/** The plan for the commits on `head` since it left `base`. The graph is the head's; a file of a crate the head no longer
 * has is placed by no rule, so it runs everything. */
export function planFor(
  base: string,
  head: string,
  full?: string,
  ws: Workspace = workspace(manifestsAt(head)),
  event?: string,
): Plan {
  const files = full || base === head ? [] : git(...DIFF, `${base}...${head}`).split("\n").filter(Boolean);
  return decide(ws, { files, full, event });
}

function summary(p: Plan): string {
  const rows = Object.entries(p.jobs).map(([name, j]) => `| ${name} | ${j.run ? "runs" : "skipped"} | ${j.why} |`);
  const more = p.unplaced.length > 20 ? ` and ${p.unplaced.length - 20} more` : "";
  const notes = [
    p.source.length ? `Crates whose source changed: ${p.source.join(", ")}` : "",
    p.tests.length ? `Crates whose tests changed: ${p.tests.join(", ")}` : "",
    p.unplaced.length ? `Files no rule places (so everything runs): ${p.unplaced.slice(0, 20).join(", ")}${more}` : "",
    p.macosHeld.length ? `Held back for a Mac's local check (cargo xtask mac-check): ${p.macosHeld.join(", ")}` : "",
  ].filter(Boolean);
  return [
    `### CI plan: ${p.full ? "everything" : "selective"}`,
    "",
    p.why,
    "",
    ...notes.flatMap((n) => [n, ""]),
    "| Job | | Why |",
    "|---|---|---|",
    ...rows,
    "",
  ].join("\n");
}

if (import.meta.main) {
  const args = process.argv.slice(2);
  const opt = (name: string) => {
    const i = args.indexOf(name);
    return i >= 0 ? args[i + 1] : undefined;
  };
  const head = opt("--head") ?? "HEAD";
  const full = opt("--full");
  const base = opt("--base") ?? (full ? head : git("merge-base", "origin/main", head).trim());
  // `--mac-jobs` (.githooks/pre-push): the macOS jobs a pull request of this change leaves to a Mac, one a line.
  if (args.includes("--mac-jobs")) {
    for (const j of planFor(base, head, full, undefined, "pull_request").macosHeld) console.log(j);
    process.exit(0);
  }
  const p = planFor(base, head, full, undefined, opt("--event"));
  const out = process.env.GITHUB_OUTPUT;
  if (out) {
    // all-green reads the plan from an environment variable, whose size is bounded: the unplaced files are cut to 20.
    const compact = { ...p, unplaced: p.unplaced.slice(0, 20), unplacedCount: p.unplaced.length };
    const lines = [`plan=${JSON.stringify(compact)}`, ...Object.entries(p.jobs).map(([name, j]) => `run_${name.replaceAll("-", "_")}=${j.run}`)];
    await Bun.write(out, `${(await Bun.file(out).text().catch(() => "")) + lines.join("\n")}\n`);
  }
  if (process.env.GITHUB_STEP_SUMMARY) await Bun.write(process.env.GITHUB_STEP_SUMMARY, summary(p));
  console.log(args.includes("--json") ? JSON.stringify(p, null, 1) : summary(p));
}
