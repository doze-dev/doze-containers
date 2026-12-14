// From what changed to what CI runs: pure, so the tests and the replay of old commits can call it with made-up or
// historical input.
import { builtFrom, reached, type Workspace } from "./graph";
import { BUILDS, EVERYTHING, GUEST_ROOT_CRATES, INERT, JOBS, type Job, SCOPED, TEST_ONLY } from "./rules";

export type Change = {
  files: string[];
  /** Run everything whatever changed (the merge queue, the nightly run, a run by hand, the `ci-all` label). */
  full?: string;
  /** The event CI runs for (`pull_request`, `merge_group`, `schedule`, `workflow_dispatch`); none plans as by hand. */
  event?: string;
  /** Whether pull requests and the merge queue run the macOS jobs (default MACOS_ON_PRS; the tests set it). */
  macosOnPrs?: boolean;
};

/** Whether pull requests and the merge queue run the macOS jobs. Off since 2026-12-15 (the owner's call, as in
 * doze-dev/doze): GitHub's free macOS runners left merge-queue runs waiting until they were cancelled unstarted, and
 * development happens on a Mac. Off, a pull request and the merge queue plan them as skipped, `.githooks/pre-push`
 * asks for `cargo xtask mac-check`'s stamp instead, and the nightly run and a run by hand still run them on macOS.
 * Turn it back on (`true`) before an engine release. */
export const MACOS_ON_PRS = false;

/** The jobs MACOS_ON_PRS holds back. */
export const MACOS_JOBS = ["macos-check", "macos-assets"] as const satisfies readonly Job[];

/** Why a held macOS job is skipped. */
export const MACOS_OFF = "macOS runs nightly; checked locally before push (cargo xtask mac-check, owner 2026-12-15)";

export type JobPlan = { run: boolean; why: string };
export type Plan = {
  full: boolean;
  why: string;
  /** Crates with a changed file: `source` reaches the crates that depend on them, `tests` only the crate itself. */
  source: string[];
  tests: string[];
  /** Every crate the change reaches (what check and macos-check are run for). */
  crates: string[];
  jobs: Record<Job, JobPlan>;
  /** Files no rule placed (each one made the run full). */
  unplaced: string[];
  /** The macOS jobs this change would run that MACOS_ON_PRS holds back on a pull request or in the merge queue: what
   * `.githooks/pre-push` asks a Mac's local check for (`plan.ts --mac-jobs`). */
  macosHeld: Job[];
};

export type Placed =
  | { kind: "everything" }
  | { kind: "scoped"; jobs: Job[]; why: string }
  | { kind: "inert" }
  | { kind: "source" | "tests"; crate: string }
  | { kind: "unplaced" };

/** Where one changed file lands. */
export function place(ws: Workspace, file: string): Placed {
  if (EVERYTHING.some((r) => r.test(file))) return { kind: "everything" };
  const scoped = SCOPED.find((r) => r.path.test(file));
  if (scoped) return { kind: "scoped", jobs: scoped.jobs, why: scoped.why };
  if (INERT.some((r) => r.test(file))) return { kind: "inert" };
  for (const [crate, dir] of ws.dirs)
    if (file.startsWith(`${dir}/`)) return { kind: TEST_ONLY.test(file.slice(dir.length + 1)) ? "tests" : "source", crate };
  return { kind: "unplaced" };
}

const list = (names: Iterable<string>) => [...names].sort().join(", ");

function everything(why: string, unplaced: string[] = []): Plan {
  const jobs = Object.fromEntries(JOBS.map((j) => [j, { run: true, why }])) as Record<Job, JobPlan>;
  return { full: true, why, source: [], tests: [], crates: [], jobs, unplaced, macosHeld: [] };
}

/** The macOS policy, applied last: it holds back what the plan would run, and says what that was. */
function holdMacos(p: Plan, change: Change): Plan {
  const held = !(change.macosOnPrs ?? MACOS_ON_PRS) && (change.event === "pull_request" || change.event === "merge_group");
  const macosHeld = held ? MACOS_JOBS.filter((j) => p.jobs[j].run) : [];
  for (const j of macosHeld) p.jobs[j] = { run: false, why: `${MACOS_OFF}; it would run: ${p.jobs[j].why}` };
  return { ...p, macosHeld };
}

export function decide(ws: Workspace, change: Change): Plan {
  return holdMacos(plan(ws, change), change);
}

function plan(ws: Workspace, change: Change): Plan {
  if (change.full) return everything(change.full);
  const source = new Set<string>();
  const tests = new Set<string>();
  const scoped = new Map<Job, Set<string>>();
  const whole: string[] = [];
  const unplaced: string[] = [];
  for (const file of change.files) {
    const p = place(ws, file);
    if (p.kind === "everything") whole.push(file);
    else if (p.kind === "unplaced") unplaced.push(file);
    else if (p.kind === "source") source.add(p.crate);
    else if (p.kind === "tests") tests.add(p.crate);
    else if (p.kind === "scoped") for (const j of p.jobs) scoped.set(j, (scoped.get(j) ?? new Set()).add(p.why));
  }
  if (unplaced.length) return everything(`no rule places ${unplaced[0]}${unplaced.length > 1 ? ` and ${unplaced.length - 1} more` : ""}`, unplaced);
  if (whole.length) return everything(`${whole[0]} changed${whole.length > 1 ? ` (and ${whole.length - 1} more such files)` : ""}: it can change every job`);

  // A crate's own tests changed: that crate. Its source changed: it and every crate that depends on it.
  const crates = new Set([...reached(ws, source), ...tests]);
  const reasons = new Map<Job, string[]>(JOBS.map((j) => [j, [...(scoped.get(j) ?? [])].map((w) => `${w} changed`)]));
  const add = (job: Job, why: string) => reasons.get(job)?.push(why);

  if (crates.size) for (const job of ["check", "macos-check"] as const) add(job, `lints and tests the workspace: ${list(crates)} changed or use what did`);
  for (const b of BUILDS) {
    const hit = [...builtFrom(ws, b.crate)].filter((c) => source.has(c));
    if (hit.length) add(b.job, `${b.what} is built from ${list(hit)}`);
  }
  const guest = GUEST_ROOT_CRATES.filter((c) => crates.has(c));
  if (guest.length) add("containers-guest-root", `its script compiles ${list(guest)}`);

  const jobs = Object.fromEntries(
    JOBS.map((j) => {
      const why = reasons.get(j) ?? [];
      return [j, why.length ? { run: true, why: why.join("; ") } : { run: false, why: "nothing it builds or tests changed" }];
    }),
  ) as Record<Job, JobPlan>;
  const ran = JOBS.filter((j) => jobs[j].run);
  const why = ran.length ? `the change reaches ${ran.length} of ${JOBS.length} jobs` : "only files no job reads changed (docs, notes, spikes)";
  return { full: false, why, source: [...source].sort(), tests: [...tests].sort(), crates: [...crates].sort(), jobs, unplaced: [], macosHeld: [] };
}
