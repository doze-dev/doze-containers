// What the planner would have run for the commits already on main: each commit against its first parent (a merged pull
// request is its merge commit, so the whole pull request is one row).
//
//   bun tools/ci-plan/replay.ts [count] [--rows]     (default 200; from origin/main; --rows prints every commit)
//
// The graph is today's (the current members and their edges) for every commit, so that the replay shows what today's
// rules would do with the same files.
import { JOBS } from "./rules";
import { manifestsAt, planFor } from "./plan";
import { workspace } from "./graph";

const args = process.argv.slice(2);
const count = Number(args.find((a) => /^\d+$/.test(a)) ?? 200);
const git = (...a: string[]) => Bun.spawnSync(["git", ...a], { stdout: "pipe" }).stdout.toString().trim();
const commits = git("log", "--first-parent", `-${count}`, "--format=%H %s", "origin/main").split("\n").filter(Boolean);
const ws = workspace(manifestsAt("origin/main"));

const ran = new Map<string, number>(JOBS.map((j) => [j, 0]));
const fullWhy = new Map<string, number>();
const rows: string[] = [];
let full = 0;
let none = 0;
let planned = 0;
for (const line of commits) {
  const [sha, ...subject] = line.split(" ");
  if (!git("rev-parse", "--verify", "--quiet", `${sha}^1`)) continue; // the root commit has nothing to compare with
  const p = planFor(`${sha}^1`, sha, undefined, ws);
  planned++;
  const jobs = JOBS.filter((j) => p.jobs[j].run);
  for (const j of jobs) ran.set(j, (ran.get(j) ?? 0) + 1);
  if (p.full) {
    full++;
    const why = p.unplaced.length ? `no rule places ${p.unplaced[0].split("/").slice(0, 2).join("/")}` : p.why.replace(/ changed.*/, "").replace(/\/.*/, "/");
    fullWhy.set(why, (fullWhy.get(why) ?? 0) + 1);
  }
  if (!jobs.length) none++;
  rows.push(`| ${sha.slice(0, 9)} | ${subject.join(" ").slice(0, 60)} | ${p.full ? "everything" : jobs.join(", ") || "none"} |`);
}
if (args.includes("--rows")) console.log(`| Commit | Subject | Jobs |\n|---|---|---|\n${rows.join("\n")}\n`);
console.log(`${planned} commits on main: ${full} would have run everything, ${none} no job at all, ${planned - full - none} some of the jobs.\n`);
console.log("| Job | Would have run | Today |\n|---|---|---|");
for (const j of JOBS) console.log(`| ${j} | ${ran.get(j)} | ${planned} |`);
const total = [...ran.values()].reduce((a, b) => a + b, 0);
console.log(`| all job runs | ${total} | ${planned * JOBS.length} |`);
console.log(`\nWhy everything ran: ${[...fullWhy].sort((a, b) => b[1] - a[1]).map(([k, v]) => `${k} (${v})`).join(", ") || "never"}`);
