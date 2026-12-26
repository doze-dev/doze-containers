// Writes docs/port/containers/COMPATIBILITY.md: what doze-containers answers to each operation of Docker's Engine API,
// from four sources that cannot drift apart:
//   - Docker's own specification, vendored at crates/doze-dockerapi/spec/swagger.yaml (pinned by tag and sha256 in the
//     notes): every path and method in it is one operation;
//   - crates/doze-dockerapi/spec/answers.tsv: what the router answers to each operation (built, answered as Docker
//     answers outside a swarm, refused by name), written from the route table by crates/doze-dockerapi/tests/spec.rs,
//     which fails when an operation has no row;
//   - crates/doze-dockerapi/spec/host-options.tsv: what the engine does with each option of a container
//     (`HostConfig`), which crates/doze-containers/src/tests/hostoptions.rs holds to what it answers;
//   - docs/port/containers/compatibility-notes.toml: why each operation not built is answered as it is.
//
//   bun tools/compat/generate.ts [--check]
//
// --check exits 1 when the page on disk differs from what would be written. Either way it exits 1, naming each, when an
// operation of the specification has no answer, an operation not built has no decision, or the specification's
// sha256 is not the one pinned.

import { readFileSync, writeFileSync, existsSync } from "node:fs";
import { join } from "node:path";

const root = join(import.meta.dir, "..", "..");
const check = process.argv.includes("--check");
const NOTES = "docs/port/containers/compatibility-notes.toml";
const ANSWERS = "crates/doze-dockerapi/spec/answers.tsv";
const OPTIONS = "crates/doze-dockerapi/spec/host-options.tsv";
const OUT = "docs/port/containers/COMPATIBILITY.md";

type Notes = {
  spec: { file: string; tag: string; commit: string; sha256: string; areas: { title: string; tags: string[] }[]; untagged: Record<string, string> };
  global: { differences: string[] };
  decision: { ops: string[]; why: string }[];
  outside: Record<string, string>;
};
type Op = { key: string; tag: string; id: string };
type Answer = { key: string; id: string; class: "built" | "as-docker" | "refused"; says: string };

const read = (path: string) => readFileSync(join(root, path), "utf8");
const notes = Bun.TOML.parse(read(NOTES)) as unknown as Notes;
const problems: string[] = [];

// The specification, pinned.
const specText = read(notes.spec.file);
const sha = new Bun.CryptoHasher("sha256").update(specText).digest("hex");
if (sha !== notes.spec.sha256) problems.push(`${notes.spec.file} has sha256 ${sha}, not the ${notes.spec.sha256} pinned in ${NOTES}`);
const version = /^\s+version:\s*"([^"]+)"/m.exec(specText)?.[1] ?? "?";

/** The operations under `paths:`. The file is Moby's, whose layout is fixed: a path at two spaces, a method at four,
 * its `operationId` and `tags` at six. (Bun's YAML reader refuses this file, so it is read by its lines, as the
 * Rust test reads it.) */
function operations(text: string): Op[] {
  const out: Op[] = [];
  let path = "";
  let inside = false;
  for (const line of text.split("\n")) {
    if (line === "paths:") { inside = true; continue; }
    if (!inside) continue;
    if (line !== "" && !line.startsWith(" ")) break;
    let m: RegExpExecArray | null;
    if ((m = /^ {2}(\/\S*):\s*$/.exec(line))) path = m[1]!;
    else if ((m = /^ {4}(get|head|post|put|delete|patch|options):\s*$/.exec(line))) out.push({ key: `${m[1]!.toUpperCase()} ${path}`, tag: "", id: "" });
    else if ((m = /^ {6}operationId:\s*"?(\w+)"?/.exec(line))) out.at(-1)!.id = m[1]!;
    else if ((m = /^ {6}tags:\s*\["?(\w+)"?/.exec(line))) out.at(-1)!.tag = m[1]!;
  }
  return out;
}

const ops = operations(specText);
for (const op of ops) if (!op.tag) op.tag = notes.spec.untagged[op.key] ?? "";

const answers = new Map<string, Answer>();
for (const line of read(ANSWERS).split("\n")) {
  if (!line || line.startsWith("#")) continue;
  const [method, path, id, cls, says] = line.split("\t");
  answers.set(`${method} ${path}`, { key: `${method} ${path}`, id: id!, class: cls as Answer["class"], says: says ?? "" });
}

// Every operation has an answer, every answer is an operation or named outside the specification.
for (const op of ops) if (!answers.has(op.key)) problems.push(`${op.key} (${op.id}) has no row in the router: run cargo test -p doze-dockerapi --test spec`);
const outside = [...answers.values()].filter((a) => !ops.some((o) => o.key === a.key));
for (const a of outside) if (!notes.spec || !(a.key in notes.outside)) problems.push(`${a.key} is outside the specification and has no line under [outside] in ${NOTES}`);
for (const key of Object.keys(notes.outside)) if (!outside.some((a) => a.key === key)) problems.push(`[outside] names ${key}, which is no row outside the specification`);

// Every operation not built is in exactly one decision; a decision names only operations not built.
const why = new Map<string, string>();
for (const d of notes.decision) {
  for (const key of d.ops) {
    const a = answers.get(key);
    if (!ops.some((o) => o.key === key)) problems.push(`a decision names ${key}, which is no operation of the specification`);
    else if (a?.class === "built") problems.push(`a decision names ${key}, which is built`);
    if (why.has(key)) problems.push(`${key} is in two decisions`);
    why.set(key, d.why);
  }
}
for (const op of ops) {
  const a = answers.get(op.key);
  if (a && a.class !== "built" && !why.has(op.key)) problems.push(`${op.key} (${a.class}) has no decision in ${NOTES}`);
}

// Areas: every operation's tag is in one.
const areaOf = (tag: string) => notes.spec.areas.find((a) => a.tags.includes(tag));
for (const op of ops) if (!areaOf(op.tag)) problems.push(`${op.key} has the tag "${op.tag}", which no area takes`);

// The options of a container: field, option, class, example, says.
const CLASSES: Record<string, string> = { works: "Works", "no-effect": "Taken, no effect", warned: "Taken with a warning", refused: "Refused" };
const options = read(OPTIONS).split("\n").filter((l) => l && !l.startsWith("#")).map((l) => l.split("\t"));
for (const o of options) if (o.length !== 5 || !(o[2]! in CLASSES)) problems.push(`${OPTIONS}: not a row: ${o.join(" ")}`);

if (problems.length) {
  console.error(problems.join("\n"));
  process.exit(1);
}

const code = (s: string) => `\`${s}\``;
const cell = (s: string) => s.replaceAll("|", "\\|");
const count = (list: Op[], cls: Answer["class"]) => list.filter((o) => answers.get(o.key)!.class === cls).length;
const total = { built: count(ops, "built"), docker: count(ops, "as-docker"), refused: count(ops, "refused") };

let md = `# doze-containers and Docker's Engine API

What doze-containers answers to each operation of Docker's Engine API ${version}, measured against Docker's own
specification, not claimed. No operation of it falls through to \`page not found\`. Each is one of:

- **Built**: the engine does it.
- **As Docker**: answered as a Docker daemon on one machine answers it when it is in no swarm and has no plugins: the
  swarm calls get Docker's own 503 and words, the plugin list is empty. What a client sees is what it sees on a plain
  Docker engine.
- **Refused**: refused by name, HTTP 501 with Docker's error body \`{"message": "Doze Containers does not ..."}\`,
  which the docker CLI prints after \`Error response from daemon:\`, saying why and, where there is one, what to do
  instead.

The operations are those of \`api/swagger.yaml\` in Moby at tag ${code(notes.spec.tag)} (commit
${code(notes.spec.commit.slice(0, 12))}, the same file as engine \`docker-v29.5.2\`), vendored at
${code(notes.spec.file)} with its sha256 pinned. \`crates/doze-dockerapi/tests/spec.rs\` fails when one of them has
no row in the router. This page is generated by \`bun tools/compat/generate.ts\` from that specification, what the
router answers (${code(ANSWERS)}) and ${code(NOTES)}; do not edit it by hand.

## Summary

**${ops.length} operations: ${total.built} built, ${total.docker} answered as Docker, ${total.refused} refused**, and
${outside.length} calls Docker routes outside its specification (below).

| Area | Operations | Built | As Docker | Refused |
|---|---|---|---|---|
`;

const areas = notes.spec.areas.map((a) => ({ title: a.title, ops: ops.filter((o) => a.tags.includes(o.tag)) }));
for (const a of areas) md += `| [${a.title}](#${a.title.toLowerCase().replace(/[^a-z0-9 ]/g, "").replaceAll(" ", "-")}) | ${a.ops.length} | ${count(a.ops, "built")} | ${count(a.ops, "as-docker")} | ${count(a.ops, "refused")} |\n`;
md += `| **All** | **${ops.length}** | **${total.built}** | **${total.docker}** | **${total.refused}** |\n`;

md += `\n## Everywhere\n\n${notes.global.differences.map((d) => `- ${d}`).join("\n")}\n`;

for (const a of areas) {
  md += `\n## ${a.title}\n\n`;
  const built = a.ops.filter((o) => answers.get(o.key)!.class === "built");
  const not = a.ops.filter((o) => answers.get(o.key)!.class !== "built");
  md += `**${built.length} of ${a.ops.length} built**; ${count(a.ops, "as-docker")} answered as Docker; ${count(a.ops, "refused")} refused.\n`;
  if (built.length) md += `\nBuilt: ${built.map((o) => `${code(o.key)} (${o.id})`).join(", ")}.\n`;
  if (not.length) {
    md += `\n| Operation | Class | Answer |\n|---|---|---|\n`;
    for (const o of not) {
      const ans = answers.get(o.key)!;
      md += `| ${code(o.key)} (${o.id}) | ${ans.class === "refused" ? "Refused" : "As Docker"} | ${cell(ans.says)} |\n`;
    }
    const reasons: string[] = [];
    for (const o of not) if (!reasons.includes(why.get(o.key)!)) reasons.push(why.get(o.key)!);
    md += `\n${reasons.map((r) => `Why: ${r}`).join("\n\n")}\n`;
  }
}

md += `\n## Container options

What each option of a container (\`HostConfig\` of \`POST /containers/create\`) does. "Host" is the VM the containers run
in on a Mac, and the machine on Linux. A refusal fails the create with the message shown; a warning is printed by the
docker CLI and the container is made. From ${code(OPTIONS)}, whose examples
\`crates/doze-containers/src/tests/hostoptions.rs\` sends to the engine. Docker's fields for Windows containers
(\`CpuCount\`, \`CpuPercent\`, \`IOMaximumIOps\`, \`IOMaximumBandwidth\`) are not read.

| Option | Field | Here |
|---|---|---|
`;
for (const [field, option, cls, , says] of options) {
  const text = cls === "refused" || cls === "warned" ? `"${says}"` : says!;
  md += `| ${cell(option!)} | ${code(field!)} | ${CLASSES[cls!]}${says ? `: ${cell(text)}` : ""} |\n`;
}

md += `\n## Outside the specification\n\nCalls Docker's daemon routes that its specification does not list.\n\n| Call | Class | Answer | Why |\n|---|---|---|---|\n`;
for (const a of outside) {
  const cls = a.class === "built" ? "Built" : a.class === "refused" ? "Refused" : "As Docker";
  md += `| ${code(a.key)} | ${cls} | ${cell(a.says || "the engine's")} | ${cell(notes.outside[a.key]!)} |\n`;
}

const out = join(root, OUT);
if (check) {
  if (!existsSync(out) || readFileSync(out, "utf8") !== md) {
    console.error(`${OUT} is out of date: run bun tools/compat/generate.ts`);
    process.exit(1);
  }
} else {
  writeFileSync(out, md);
  console.log(`wrote ${OUT}: ${ops.length} operations, ${total.built} built, ${total.docker} as Docker, ${total.refused} refused`);
}
