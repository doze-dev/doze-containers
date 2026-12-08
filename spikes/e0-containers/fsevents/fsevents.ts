// fsevents.ts: what four kinds of watcher in containers hear of changes made on the Mac in a bound folder, and how
// long after the change. Run by fsevents.sh, which starts a throwaway engine:
//
//   bun fsevents.ts DIR BIN
//
// DIR is the folder bound (at /w) into four containers, each running one watcher:
//   inotifywait  inotify-tools' `inotifywait -m -r` (shell scripts, entr-like loops)
//   chokidar     chokidar 4 on Node 22 (Vite, webpack, nodemon)
//   notify       Rust's notify, recursive (watchexec, cargo-watch, watchfiles and so uvicorn --reload)
//   fsnotify     Go's fsnotify with a watch added for each folder made (air, reflex)
// BIN holds the notify-watch and fsnotify-watch programs (linux/arm64) and chokidar-watch.mjs.
//
// Each watcher prints `<kind> <path under /w>`, the kinds create, delete, modify, from, to. For each change, ten
// times: note the time, make the change, wait until every watcher has printed what the change means. The time is
// to the line's arrival here. A change not heard within 5 s is missed. Then a batch of 2,000 new files in a new
// folder: how many each watcher heard, and when the last one came.
import { appendFileSync, mkdirSync, renameSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";

const [dir, bin] = process.argv.slice(2);
if (!dir || !bin) {
  console.error("usage: bun fsevents.ts DIR BIN");
  process.exit(2);
}
const ROUNDS = Number(process.env.FSEVENTS_ROUNDS ?? 10);
const PATIENCE_MS = 5000;
const BATCH = Number(process.env.FSEVENTS_BATCH ?? 2000);
const A = "public.ecr.aws/docker/library/alpine:3.20";
const NODE = "public.ecr.aws/docker/library/node:22-alpine";

type Line = { kind: string; path: string; at: number };
type Watcher = { name: string; lines: Line[]; child: ReturnType<typeof Bun.spawn> };

const run = (name: string, image: string, script: string) =>
  ["docker", "run", "--rm", "-i", "--name", `fsev-${name}-${process.pid}`, "-v", `${dir}:/w`, "-v", `${bin}:/x:ro`,
    image, "sh", "-c", script];

const INOTIFY = { create: "create", delete: "delete", modify: "modify", moved_from: "from", moved_to: "to" } as Record<string, string>;
const COMMANDS: Record<string, string[]> = {
  inotifywait: run("inotifywait", A,
    "for t in 1 2 3 4 5; do apk add -q inotify-tools >/dev/null 2>&1 && break; sleep 2; done; command -v inotifywait >/dev/null && { (sleep 1; echo watching) & exec inotifywait -m -r -q -e create,delete,modify,moved_from,moved_to --format '%e %w%f' /w; }"),
  chokidar: run("chokidar", NODE,
    "cd /tmp && npm i -s --no-audit --no-fund chokidar@4 >/dev/null 2>&1 && cp /x/chokidar-watch.mjs . && exec node chokidar-watch.mjs /w"),
  notify: run("notify", A, "exec /x/notify-watch /w"),
  fsnotify: run("fsnotify", A, "exec /x/fsnotify-watch /w"),
};

/** One watcher's output as lines of kind and path. */
function parse(name: string, text: string): { kind: string; path: string } | undefined {
  if (name === "inotifywait") {
    const [events, ...rest] = text.split(" ");
    const kind = INOTIFY[(events ?? "").split(",")[0]!.toLowerCase()];
    return kind ? { kind, path: rest.join(" ").replace(/^\/w\//, "") } : undefined;
  }
  const at = text.indexOf(" ");
  return at > 0 ? { kind: text.slice(0, at), path: text.slice(at + 1) } : undefined;
}

let wake: (() => void) | undefined;
function start(name: string): Promise<Watcher> {
  const child = Bun.spawn(COMMANDS[name]!, { stdout: "pipe", stderr: "inherit", stdin: "pipe" });
  const w: Watcher = { name, lines: [], child };
  return new Promise((ready) => {
    (async () => {
      const decoder = new TextDecoder();
      let rest = "";
      for await (const chunk of child.stdout as ReadableStream<Uint8Array>) {
        const at = performance.now();
        rest += decoder.decode(chunk);
        const parts = rest.split("\n");
        rest = parts.pop() ?? "";
        for (const text of parts) {
          if (text.trim() === "watching") {
            ready(w);
            continue;
          }
          const line = parse(name, text.trim());
          if (line) w.lines.push({ ...line, at });
          if (process.env.FSEVENTS_LOG) console.log(`      ${name}: ${text}`);
        }
        wake?.();
      }
    })();
  });
}

const sleep = (ms: number) => new Promise((done) => setTimeout(done, ms));
type Want = (lines: Line[]) => boolean;
const saw = (kinds: string[], path: string): Want => (lines) => lines.some((l) => kinds.includes(l.kind) && l.path === path);
const both = (a: Want, b: Want): Want => (lines) => a(lines) && b(lines);

/** Waits until `want` holds for the lines since `from`; the time it first held, or undefined. */
async function heard(w: Watcher, from: number, want: Want, t0: number): Promise<number | undefined> {
  const until = performance.now() + PATIENCE_MS;
  for (;;) {
    for (let n = from + 1; n <= w.lines.length; n++) {
      if (want(w.lines.slice(from, n))) return w.lines[n - 1]!.at - t0;
    }
    const left = until - performance.now();
    if (left <= 0) return undefined;
    await Promise.race([new Promise<void>((done) => (wake = done)), sleep(Math.min(left, 20))]);
  }
}

type Row = { times: number[]; missed: number; paired: number };
const table = new Map<string, Map<string, Row>>();
async function change(watchers: Watcher[], kind: string, act: () => void, want: Want, pairedBy?: Want) {
  const marks = watchers.map((w) => w.lines.length);
  const t0 = performance.now();
  act();
  const got = await Promise.all(watchers.map((w, i) => heard(w, marks[i]!, want, t0)));
  const rows = table.get(kind) ?? new Map<string, Row>();
  table.set(kind, rows);
  watchers.forEach((w, i) => {
    const row = rows.get(w.name) ?? { times: [], missed: 0, paired: 0 };
    rows.set(w.name, row);
    const ms = got[i];
    if (ms === undefined) row.missed++;
    else row.times.push(ms);
    if (pairedBy && pairedBy(w.lines.slice(marks[i]!))) row.paired++;
  });
  await sleep(300);
}

const p = (...parts: string[]) => join(dir, ...parts);
mkdirSync(p("d1"), { recursive: true });
mkdirSync(p("d2"), { recursive: true });
writeFileSync(p("e.txt"), "e\n");
writeFileSync(p("s.txt"), "first\n");
for (let i = 0; i < ROUNDS; i++) {
  writeFileSync(p(`m${i}.txt`), "m\n");
  writeFileSync(p("d1", `x${i}`), "x\n");
}
await sleep(500);

const started = Promise.all(Object.keys(COMMANDS).map(start));
const watchers = await Promise.race([started, sleep(180_000).then(() => undefined)]);
if (!watchers) {
  console.error("a watcher did not start within 3 minutes");
  process.exit(2);
}
await sleep(1000);
console.log(`watching: ${watchers.map((w) => w.name).join(", ")}`);

for (let i = 0; i < ROUNDS; i++) {
  await change(watchers, "edit in place", () => appendFileSync(p("e.txt"), `${i}\n`), saw(["modify"], "e.txt"));
  await change(watchers, "new file", () => writeFileSync(p(`c${i}.txt`), "c\n"), saw(["create", "to"], `c${i}.txt`));
  await change(watchers, "file removed", () => rmSync(p(`c${i}.txt`)), saw(["delete", "from"], `c${i}.txt`));
  await change(watchers, "move in a folder", () => renameSync(p(`m${i}.txt`), p(`m${i}.moved`)),
    both(saw(["delete", "from"], `m${i}.txt`), saw(["create", "to"], `m${i}.moved`)),
    both(saw(["from"], `m${i}.txt`), saw(["to"], `m${i}.moved`)));
  await change(watchers, "move across folders", () => renameSync(p("d1", `x${i}`), p("d2", `x${i}`)),
    both(saw(["delete", "from"], `d1/x${i}`), saw(["create", "to"], `d2/x${i}`)),
    both(saw(["from"], `d1/x${i}`), saw(["to"], `d2/x${i}`)));
  await change(watchers, "save by rename", () => {
    writeFileSync(p(".s.tmp"), `version ${i}\n`);
    renameSync(p(".s.tmp"), p("s.txt"));
  }, saw(["create", "to", "modify"], "s.txt"));
  await change(watchers, "new folder with a file", () => {
    mkdirSync(p(`n${i}`, "sub"), { recursive: true });
    writeFileSync(p(`n${i}`, "sub", "f.txt"), "f\n");
  }, saw(["create", "to"], `n${i}`));
  await sleep(700);
  await change(watchers, "edit in the new folder", () => appendFileSync(p(`n${i}`, "sub", "f.txt"), "more\n"),
    saw(["modify"], `n${i}/sub/f.txt`));
  await change(watchers, "folder removed", () => rmSync(p(`n${i}`), { recursive: true }), saw(["delete", "from"], `n${i}`));
}

const median = (xs: number[]) => {
  const s = [...xs].sort((a, b) => a - b);
  return s.length ? s[Math.floor((s.length - 1) / 2)]! : NaN;
};
const f = (x: number) => (Number.isNaN(x) ? "-" : x.toFixed(0));
const names = watchers.map((w) => w.name);
console.log(`\n| Change (${ROUNDS} each) | ${names.join(" | ")} |`);
console.log(`|---|${names.map(() => "---").join("|")}|`);
let missed = 0;
for (const [kind, rows] of table) {
  const cells = names.map((n) => {
    const r = rows.get(n)!;
    missed += r.missed;
    const pair = kind.startsWith("move") ? `, ${r.paired} as moves` : "";
    return `${f(median(r.times))} (${f(Math.min(...r.times))} to ${f(Math.max(...r.times))})${r.missed ? `, ${r.missed} missed` : ""}${pair}`;
  });
  console.log(`| ${kind} | ${cells.join(" | ")} |`);
}

// A batch: a new folder, then BATCH files written into it at once.
mkdirSync(p("many"));
await sleep(1500);
const marks = watchers.map((w) => w.lines.length);
const t0 = performance.now();
for (let i = 0; i < BATCH; i++) writeFileSync(p("many", `f${i}`), "x");
const wrote = performance.now() - t0;
await sleep(Number(process.env.FSEVENTS_BATCH_WAIT ?? 15000));
console.log(`\nA batch of ${BATCH} new files in a folder (written in ${wrote.toFixed(0)} ms):`);
watchers.forEach((w, i) => {
  const seen = new Map<string, number>();
  for (const l of w.lines.slice(marks[i])) {
    if ((l.kind === "create" || l.kind === "to") && l.path.startsWith("many/") && !seen.has(l.path)) seen.set(l.path, l.at - t0);
  }
  const last = Math.max(...seen.values());
  console.log(`  ${w.name}: ${seen.size} of ${BATCH} heard, the last ${f(last)} ms after the first write`);
  if (seen.size < BATCH) missed++;
});

for (const w of watchers) w.child.kill();
console.log(missed === 0 ? "\nALL HEARD" : `\nMISSED: ${missed}`);
process.exit(missed === 0 ? 0 : 1);
