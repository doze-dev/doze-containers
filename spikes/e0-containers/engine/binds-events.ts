// binds-events.ts: how long after a change on the Mac a watcher in a container says so. Run by binds-bench.sh:
//
//   bun binds-events.ts DIR LABEL WATCHER -- docker run ... (a watcher of DIR that prints one line per event)
//
// For each kind of change, ten times: note the time, make the change in DIR, wait for the watcher's next line.
// The time is to the line's arrival here, so the container's output stream is in it (about a millisecond).
// Prints one table row per kind: min, median, max in ms, and how many changes no line came for within 5 s.
import { appendFileSync, renameSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";

const split = process.argv.indexOf("--");
const [dir, label, watcher] = process.argv.slice(2, split);
const command = process.argv.slice(split + 1);
if (!dir || !label || !watcher || command.length === 0) {
  console.error("usage: bun binds-events.ts DIR LABEL WATCHER -- COMMAND...");
  process.exit(2);
}
const ROUNDS = 10;
const PATIENCE_MS = 5000;

const child = Bun.spawn(command, { stdout: "pipe", stderr: "inherit" });
let lines = 0;
let wake: (() => void) | undefined;
(async () => {
  const decoder = new TextDecoder();
  for await (const chunk of child.stdout) {
    lines += decoder.decode(chunk).split("\n").filter((line) => line.trim() !== "").length;
    wake?.();
  }
})();

const sleep = (ms: number) => new Promise((done) => setTimeout(done, ms));
/** Waits until a line arrives or the patience runs out; says whether one came. */
async function nextLine(seen: number): Promise<boolean> {
  const until = performance.now() + PATIENCE_MS;
  while (lines === seen) {
    const left = until - performance.now();
    if (left <= 0) return false;
    await Promise.race([new Promise<void>((done) => (wake = done)), sleep(left)]);
  }
  return true;
}
/** Waits until no line has come for a while: the events of one change are over. */
async function quiet(): Promise<void> {
  for (let seen = -1; seen !== lines; ) {
    seen = lines;
    await sleep(400);
  }
}

const file = join(dir, "app.js");
const fresh = join(dir, "fresh.js");
const staged = join(dir, "..", ".app.js.staged");
const changes: [string, (n: number) => void][] = [
  ["edit in place", (n) => appendFileSync(file, `// ${n}\n`)],
  ["save by rename", (n) => (writeFileSync(staged, `saved ${n}\n`), renameSync(staged, file))],
  ["new file", (n) => writeFileSync(fresh, `${n}\n`)],
  ["file removed", () => rmSync(fresh)],
];

// The watcher needs a moment to be watching, and the engine's own watch of the folder begins at the start.
await sleep(4000);
await quiet();
const results = new Map<string, number[]>(changes.map(([kind]) => [kind, []]));
const missed = new Map<string, number>(changes.map(([kind]) => [kind, 0]));
for (let round = 0; round < ROUNDS; round++) {
  for (const [kind, change] of changes) {
    const seen = lines;
    const began = performance.now();
    change(round);
    if (await nextLine(seen)) results.get(kind)?.push(performance.now() - began);
    else missed.set(kind, (missed.get(kind) ?? 0) + 1);
    await quiet();
  }
}
child.kill();
for (const [kind] of changes) {
  const times = (results.get(kind) ?? []).sort((a, b) => a - b);
  const at = (q: number) => (times.length ? Math.round(times[Math.min(times.length - 1, Math.floor(q * times.length))]) : "-");
  console.log(`| ${label} | ${watcher} | ${kind} | ${at(0)} | ${at(0.5)} | ${at(1)} | ${missed.get(kind)} of ${ROUNDS} |`);
}
process.exit(0);
