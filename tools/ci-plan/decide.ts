// From what changed to what CI runs: pure, so the tests and the replay of old commits can call it with made-up or
// historical input.
import { builtFrom, reached, type Workspace } from "./graph";
import { BUILDS, EVERYTHING, GUEST_ROOT_CRATES, INERT, JOBS, type Job, MAC_CHECKS, type MacCheck, SCOPED, TEST_ONLY } from "./rules";

export type Change = {
  files: string[];
  /** Run everything whatever changed (the merge queue, the nightly run, a run by hand, the `ci-all` label). */
  full?: string;
};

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
  /** The parts of `cargo xtask mac-check` the change reaches. No CI job runs them, so they are not in `jobs`: when any
   * of them runs, `.githooks/pre-push` asks for a Mac's stamp (`plan.ts --mac-checks`). */
  mac: Record<MacCheck, JobPlan>;
  /** Those parts as `cargo xtask mac-check` is asked for them (`plan.ts --mac-checks`). Each is whole: macos-check was the
   * whole workspace's lint and tests in CI too. A Mac's stamp holds the same words, and `.githooks/pre-push` wants every
   * one of them. */
  macWords: string[];
};

export type Placed =
  | { kind: "everything" }
  | { kind: "scoped"; jobs: (Job | MacCheck)[]; why: string }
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
  const all = (names: readonly string[]) => Object.fromEntries(names.map((n) => [n, { run: true, why }]));
  return { full: true, why, source: [], tests: [], crates: [], jobs: all(JOBS) as Plan["jobs"], unplaced, mac: all(MAC_CHECKS) as Plan["mac"], macWords: [...MAC_CHECKS] };
}

export function decide(ws: Workspace, change: Change): Plan {
  if (change.full) return everything(change.full);
  const source = new Set<string>();
  const tests = new Set<string>();
  const scoped = new Map<Job | MacCheck, Set<string>>();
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
  const reasons = new Map<Job | MacCheck, string[]>([...JOBS, ...MAC_CHECKS].map((j) => [j, [...(scoped.get(j) ?? [])].map((w) => `${w} changed`)]));
  const add = (job: Job | MacCheck, why: string) => reasons.get(job)?.push(why);

  if (crates.size) for (const job of ["check", "macos-check"] as const) add(job, `lints and tests the workspace: ${list(crates)} changed or use what did`);
  for (const b of BUILDS) {
    const hit = [...builtFrom(ws, b.crate)].filter((c) => source.has(c));
    if (hit.length) add(b.job, `${b.what} is built from ${list(hit)}`);
  }
  const guest = GUEST_ROOT_CRATES.filter((c) => crates.has(c));
  if (guest.length) add("containers-guest-root", `its script compiles ${list(guest)}`);

  const planned = (names: readonly (Job | MacCheck)[]) =>
    Object.fromEntries(
      names.map((n) => {
        const why = reasons.get(n) ?? [];
        return [n, why.length ? { run: true, why: why.join("; ") } : { run: false, why: "nothing it builds or tests changed" }];
      }),
    );
  const jobs = planned(JOBS) as Plan["jobs"];
  const mac = planned(MAC_CHECKS) as Plan["mac"];
  const ran = JOBS.filter((j) => jobs[j].run);
  const macOnly = MAC_CHECKS.some((n) => mac[n].run) ? "only files a Mac's check reads changed" : "only files no job reads changed (docs, notes, spikes)";
  const why = ran.length ? `the change reaches ${ran.length} of ${JOBS.length} jobs` : macOnly;
  return { full: false, why, source: [...source].sort(), tests: [...tests].sort(), crates: [...crates].sort(), jobs, unplaced: [], mac, macWords: MAC_CHECKS.filter((n) => mac[n].run) };
}
