// The release workflow's side: what a draft must hold before its files go on, and what no edit of the draft gets past.
import { describe, expect, test } from "bun:test";
import { existsSync, readdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { check, summary, type Tagged } from "./check";
import { COMMIT, FakeHub, key, machO, TEAM, temp } from "./fake";
import { MANIFEST, type MacBuild, parse, sha256, SIGNATURE } from "./manifest";
import type { Rules } from "./rules";
import { sign, SIGNERS } from "./signature";

const TAG = "engine/v1.2.3";
const BIN = "thing-1.2.3.bin";
const rules: Rules = {
  repository: "doze-dev/example",
  workflow: "w.yml",
  version: (t) => /^engine\/v(\d+\.\d+\.\d+)$/.exec(t)?.[1],
  treeVersion: () => "1.2.3",
  tag: (v) => `engine/v${v}`,
  files: (v) => [`thing-${v}.bin`],
  checks: ["it runs"],
  programs: (dir, v) => [{ name: "thing", bytes: readFileSync(join(dir, `thing-${v}.bin`)), newestMacos: "26.0", identifier: "dev.doze.example.thing" }],
};
const owner = key("owner");
const at: Tagged = { tag: TAG, commit: COMMIT, onMain: true, signers: owner.signers, run: "42" };
const fixture = () => JSON.parse(readFileSync(join(import.meta.dir, "fixtures/mac-build.json"), "utf8")) as MacBuild;

/** A draft as the Mac leaves it, with a change to the manifest before it is signed. */
function draft(change: (m: MacBuild) => void = () => {}, who = owner, bin = machO([26, 0])) {
  const m = fixture();
  m.files[0] = { name: BIN, bytes: bin.length, sha256: sha256(bin) };
  change(m);
  const path = join(temp(), MANIFEST);
  writeFileSync(path, JSON.stringify(m));
  sign(path, who.path);
  const hub = new FakeHub();
  hub.tags.set(TAG, COMMIT);
  const files = { [BIN]: bin, [MANIFEST]: readFileSync(path), [SIGNATURE]: readFileSync(`${path}.sig`) };
  hub.add(TAG, true, files);
  return { hub, files };
}
const swap = (hub: FakeHub, name: string, content: Buffer) => {
  hub.all[0].assets = hub.all[0].assets.filter((a) => a.name !== name);
  hub.asset(hub.all[0], name, content);
};
async function refusal(hub: FakeHub, tagged: Partial<Tagged> = {}, by: Rules = rules) {
  const out = join(temp(), "out");
  const e = await check(hub, by, { ...at, ...tagged }, out).then(
    () => undefined,
    (e: Error) => e,
  );
  if (!e) throw new Error("it was accepted");
  expect(existsSync(out)).toBe(false);
  expect(hub.log).toEqual([]);
  return e.message;
}

test("the Mac's files, whole and signed, are taken; the draft is not changed", async () => {
  const { hub } = draft();
  const out = join(temp(), "out");
  const m = await check(hub, rules, at, out);
  expect(readdirSync(out).sort()).toEqual([MANIFEST, SIGNATURE, BIN].sort());
  expect(hub.log).toEqual([]);
  expect(summary(m)).toContain("Built on the owner's Mac, not by GitHub");
});

describe("missing files", () => {
  test("no draft: says so, and what to type", async () => {
    const hub = new FakeHub();
    hub.tags.set(TAG, COMMIT);
    const said = await refusal(hub);
    expect(said).toContain("has no macOS files from the owner's Mac yet, so nothing was published");
    expect(said).toContain("just release-mac engine/v1.2.3 --upload");
    expect(said).toContain("gh run rerun 42 --failed -R doze-dev/example");
  });
  test.each([BIN, MANIFEST, SIGNATURE])("a draft without %s", async (name) => {
    const { hub } = draft();
    hub.all[0].assets = hub.all[0].assets.filter((a) => a.name !== name);
    expect(await refusal(hub)).toContain(`missing: ${name}`);
  });
});

describe("the wrong place", () => {
  test("a commit that is not on main", async () => expect(await refusal(draft().hub, { onMain: false })).toContain("is not on main"));
  test("a tag moved since the run began", async () => {
    const { hub } = draft();
    hub.tags.set(TAG, "2222222222222222222222222222222222222222");
    expect(await refusal(hub)).toContain("names 2222");
  });
  test("a tag of something else", async () => expect(await refusal(draft().hub, { tag: "v1.2.3" })).toContain("is not a tag this workflow releases"));
  test("a release that is already published", async () => {
    const { hub } = draft();
    hub.all[0].draft = false;
    expect(await refusal(hub)).toContain("already released");
  });
  test("two drafts of one tag", async () => {
    const { hub } = draft();
    hub.add(TAG, true);
    expect(await refusal(hub)).toContain("2 draft releases");
  });
});

describe("whoever can edit the draft cannot", () => {
  test("swap a file", async () => {
    const { hub } = draft();
    swap(hub, BIN, machO([11, 0]));
    expect(await refusal(hub)).toContain(`${BIN} has sha256`);
  });
  test("swap a file and correct the manifest", async () => {
    const { hub, files } = draft();
    const bin = machO([11, 0]);
    const m = parse(files[MANIFEST].toString());
    m.files[0].sha256 = sha256(bin);
    swap(hub, BIN, bin);
    swap(hub, MANIFEST, Buffer.from(JSON.stringify(m)));
    expect(await refusal(hub)).toContain(`the signature is not by a key ${SIGNERS} on main lists`);
  });
  test("sign it with a key of their own", async () => expect(await refusal(draft(() => {}, key("someone")).hub)).toContain("the signature is not by a key"));
  test("bring files the owner signed for another tag, commit or repository", async () => {
    for (const change of [(m: MacBuild) => (m.tag = "engine/v1.2.2"), (m: MacBuild) => (m.commit = "3".repeat(40)), (m: MacBuild) => (m.repository = "doze-dev/doze")])
      expect(await refusal(draft((m) => void change(m)).hub)).toContain("and this release is");
  });
  test("bring a dry run", async () => expect(await refusal(draft((m) => void (m.dryRun = true)).hub)).toContain("never released"));
});

test("with no key on main, nothing passes, and the message says which step is missing", async () => {
  expect(await refusal(draft().hub, { signers: "# none yet\n" })).toContain("lists no key");
});

describe("a manifest the owner signed is still held to the release's rules", () => {
  test.each<[string, (m: MacBuild) => void, string]>([
    ["a check that did not run", (m) => void (m.checks = []), 'the check "it runs" passed'],
    ["a check that did not pass", (m) => void ((m.checks[0] as { result: string }).result = "failed"), 'the check "it runs" passed'],
    ["a file too many", (m) => void m.files.push({ name: "extra", bytes: 1, sha256: "0".repeat(64) }), "it names extra"],
    ["another target", (m) => void ((m as { target: string }).target = "x86_64-apple-darwin"), "built for x86_64"],
    ["a size that is not the file's", (m) => void (m.files[0].bytes = 5), "bytes, and"],
  ])("%s", async (_, change, why) => expect(await refusal(draft(change).hub)).toContain(why));
  test("a program for a newer macOS", async () => expect(await refusal(draft(() => {}, owner, machO([27, 0])).hub)).toContain("needs macOS 27.0"));
});

describe("a product that is to be notarised", () => {
  const by = { ...rules, team: TEAM };
  const yes = { team: TEAM, submission: "00000000-0000-4000-8000-000000000001", accepted: "2026-12-28T21:00:00Z" };
  test("is taken with its team's signature and Apple's yes, and the summary names both", async () => {
    const m = await check(draft((m) => void (m.apple = yes)).hub, by, at, join(temp(), "out"));
    expect(summary(m)).toContain(`Signed by Apple team ${TEAM}, and notarised: submission ${yes.submission}`);
  });
  test.each<[string, MacBuild["apple"], string]>([
    ["signed ad hoc", undefined, "signed ad hoc"],
    ["signed by another team", { ...yes, team: "ZZZZZ99999" }, "signed by team ZZZZZ99999, not"],
    ["never sent to Apple", { team: TEAM }, "Apple has not accepted"],
    ["still waiting for Apple", { ...yes, accepted: undefined }, "Apple has not accepted"],
  ])("is refused %s", async (_, apple, why) => expect(await refusal(draft((m) => void (m.apple = apple)).hub, {}, by)).toContain(why));
  test("until then, ad hoc is what a release is, and the summary says so", async () => {
    expect(summary(await check(draft().hub, rules, at, join(temp(), "out")))).toContain("Signed ad hoc, not notarised.");
  });
  test("the manifest's word on it has to be whole", () => {
    for (const apple of ["yes", {}, { team: TEAM, submission: 1 }]) expect(() => parse(JSON.stringify({ ...fixture(), apple }))).toThrow('"apple" does not name a team');
  });
});

test("a manifest's file names cannot leave the folder", () => {
  for (const name of ["../x", "/etc/passwd", "a/b", ".hidden", ""]) {
    const m = fixture();
    m.files[0].name = name;
    expect(() => parse(JSON.stringify(m))).toThrow("not a plain name");
  }
  expect(() => parse("{")).toThrow("not JSON");
  expect(() => parse('{"format": 2}')).toThrow("format 2");
});
