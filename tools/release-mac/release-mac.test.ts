// The Mac's side: what it refuses, what its build sees of the owner's shell, and what an upload may touch.
import { describe, expect, test } from "bun:test";
import { mkdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { COMMIT, FakeHub, key, machO, temp } from "./fake";
import { program, unfit } from "./macho";
import { MANIFEST, SIGNATURE } from "./manifest";
import { buildEnv, type Facts, gather, macChecked, refusals } from "./preflight";
import { args, kept, personalPaths, upload, uploadRefusals } from "./release-mac";
import type { Rules } from "./rules";
import { unlocked } from "./signature";

const good: Facts = { platform: "darwin-arm64", status: "", head: COMMIT, localTag: COMMIT, remoteTag: COMMIT, onMain: true, macChecked: true, origin: "https://github.com/doze-dev/example.git" };
const ask = { tag: "engine/v1.2.3", repository: "doze-dev/example", dryRun: false, upload: true };
const OTHER = "2222222222222222222222222222222222222222";

describe("the build is refused", () => {
  test("not when everything is right", () => {
    expect(refusals(good, ask)).toEqual([]);
    expect(refusals({ ...good, origin: "git@github.com:doze-dev/example" }, ask)).toEqual([]);
  });
  test.each([
    ["on another machine", { platform: "linux-x64" }, "Apple-silicon Mac"],
    ["with an uncommitted change", { status: " M Cargo.lock" }, "M Cargo.lock"],
    ["with an untracked file", { status: "?? new.rs" }, "not clean"],
    ["without the tag", { localTag: undefined }, "there is no tag engine/v1.2.3 here"],
    ["with HEAD elsewhere", { head: OTHER }, "git switch --detach engine/v1.2.3"],
    ["when GitHub's tag names another commit", { remoteTag: OTHER }, "the tag was moved"],
    ["off main", { onMain: false }, "not on origin/main"],
    ["in a fork or a mirror", { origin: "https://github.com/someone/example" }, "not doze-dev/example"],
    ["in a repository whose name only ends the same", { origin: "https://evil.test/github.com.doze-dev/example" }, "not doze-dev/example"],
  ])("%s", (_, change, why) => {
    const said = refusals({ ...good, ...change } as Facts, ask);
    expect(said.join("\n")).toContain(why);
  });
  test("for an upload before the tag is pushed, not for a build", () => {
    expect(refusals({ ...good, macChecked: false }, { ...ask, upload: false })).toEqual([]);
    expect(refusals({ ...good, macChecked: false }, { ...ask, upload: true }).join()).toContain("mac-check --all");
    // Only a whole run, on this tree, and only the last word on it.
    expect(macChecked("aaa macos-check all\n", "aaa")).toBe(true);
    for (const [stamps, tree] of [["aaa macos-check macos-os\n", "aaa"], ["bbb all\n", "aaa"], ["aaa all\naaa macos-check\n", "aaa"], ["aaa\n", "aaa"], [" all\n", ""]]) expect(macChecked(stamps, tree)).toBe(false);
    const f = { ...good, remoteTag: undefined };
    expect(refusals(f, ask)).toEqual(["engine/v1.2.3 is not on GitHub yet: git push origin engine/v1.2.3"]);
    expect(refusals(f, { ...ask, upload: false })).toEqual([]);
  });
  test("a dry run needs no tag, but a clean tree, and is never uploaded", () => {
    const f = { ...good, localTag: undefined, remoteTag: undefined, onMain: false };
    expect(refusals(f, { ...ask, dryRun: true, upload: false })).toEqual([]);
    expect(refusals({ ...f, status: " M a" }, { ...ask, dryRun: true, upload: false })).toHaveLength(1);
    expect(refusals(f, { ...ask, dryRun: true }).join()).toContain("never released");
  });
});

test("the facts are git's: a clean tagged commit on main, then each way it stops being one", () => {
  const dir = temp();
  const [origin, repo] = [join(dir, "origin"), join(dir, "repo")];
  const git = (cwd: string, ...a: string[]) => {
    const r = Bun.spawnSync(["git", "-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false", "-c", "tag.gpgsign=false", "-C", cwd, ...a]);
    if (r.exitCode !== 0) throw new Error(`git ${a.join(" ")}: ${r.stderr}`);
    return r.stdout.toString().trim();
  };
  mkdirSync(repo);
  Bun.spawnSync(["git", "init", "-q", "--bare", "-b", "main", origin]);
  git(repo, "init", "-q", "-b", "main");
  git(repo, "remote", "add", "origin", origin);
  git(repo, "commit", "-q", "--allow-empty", "-m", "one");
  git(repo, "tag", "-a", "engine/v1.2.3", "-m", "annotated");
  git(repo, "push", "-q", "origin", "main", "engine/v1.2.3");
  const head = git(repo, "rev-parse", "HEAD");
  expect(gather(repo, ask)).toMatchObject({ status: "", head, localTag: head, remoteTag: head, onMain: true, origin });

  writeFileSync(join(repo, "stray"), "x");
  expect(gather(repo, ask).status).toBe("?? stray");
  git(repo, "add", "stray");
  git(repo, "commit", "-q", "-m", "two, never pushed");
  expect(gather(repo, ask)).toMatchObject({ status: "", localTag: head, onMain: false });
  git(repo, "tag", "-f", "engine/v1.2.3");
  expect(gather(repo, ask)).toMatchObject({ localTag: git(repo, "rev-parse", "HEAD"), remoteTag: head });
  git(repo, "remote", "set-url", "origin", join(dir, "gone"));
  expect(() => gather(repo, ask)).toThrow("git fetch origin main failed");
});

test("nothing of the owner's shell reaches the build but what is listed", () => {
  const env = buildEnv(
    { HOME: "/Users/someone", PATH: "/opt/homebrew/bin", TMPDIR: "/t/", DOZE_SIGN_ID: "x", DOZE_RELEASE_IDENTITY: "x", DOZE_RELEASE_NOTARY_PROFILE: "x", GH_TOKEN: "x", RUSTFLAGS: "x", RUSTC_WRAPPER: "x", SDKROOT: "x", CARGO_TARGET_DIR: "x", CARGO_BUILD_JOBS: "2" },
    "/w",
    { RUSTFLAGS: "-D warnings" },
  );
  expect(env).toMatchObject({ RUSTFLAGS: "-D warnings", CARGO_BUILD_JOBS: "2", HOME: "/w/home", CARGO_HOME: "/w/cargo" });
  expect(env.PATH).toBe("/Users/someone/.cargo/bin:/usr/bin:/bin:/usr/sbin:/sbin");
  for (const k of ["DOZE_SIGN_ID", "DOZE_RELEASE_IDENTITY", "DOZE_RELEASE_NOTARY_PROFILE", "GH_TOKEN", "RUSTC_WRAPPER", "SDKROOT", "CARGO_TARGET_DIR"]) expect(env).not.toHaveProperty(k);
});

test("the words it takes: upload only when asked", () => {
  expect(args(["engine/v1.2.3"])).toEqual({ tag: "engine/v1.2.3", upload: false, dryRun: false, rebuild: false, sign: false });
  expect(args(["engine/v1.2.3", "--upload", "--key", "k"])).toMatchObject({ upload: true, key: "k" });
  expect(args(["--dry-run"])).toEqual({ upload: false, dryRun: true, rebuild: false, sign: false });
  expect(args(["--dry-run", "--sign"])).toMatchObject({ dryRun: true, sign: true, upload: false });
  expect(() => args([])).toThrow("which release?");
  expect(() => args(["engine/v1.2.3", "--publish"])).toThrow("unknown argument --publish");
});

const rules: Rules = {
  repository: "doze-dev/example",
  workflow: "w.yml",
  version: (t) => /^engine\/v(\d+\.\d+\.\d+)$/.exec(t)?.[1],
  treeVersion: () => "1.2.3",
  tag: (v) => `engine/v${v}`,
  files: (v) => [`thing-${v}.bin`],
  checks: ["it runs"],
  programs: () => [],
};

describe("the upload is refused before the build", () => {
  const k = key();
  const mine = { publicKey: k.publicKey, path: k.path };
  const why = async (hub: FakeHub, r = rules, who: { publicKey?: string; path: string } = mine, signers = k.signers) => (await uploadRefusals(hub, r, "engine/v1.2.3", "1.2.3", who, signers)).join("\n");
  test("not with a key anyone here could use", async () => {
    expect(await why(new FakeHub(), rules, { ...mine, unlocked: true })).toContain("has no passphrase");
    const dir = temp();
    for (const [name, words] of [["open", ""], ["locked", "some words"]]) {
      expect(Bun.spawnSync(["ssh-keygen", "-q", "-t", "ed25519", "-N", words, "-C", "test", "-f", join(dir, name)]).exitCode).toBe(0);
      expect(unlocked(join(dir, name))).toBe(name === "open");
    }
  });
  test("not with no release, or one draft", async () => {
    const hub = new FakeHub();
    expect(await why(hub)).toBe("");
    hub.add("engine/v1.2.3", true);
    expect(await why(hub)).toBe("");
    hub.add("engine/v1.2.3", true);
    expect(await why(hub)).toContain("more than one draft");
  });
  test("when it is already released", async () => {
    const hub = new FakeHub();
    hub.add("engine/v1.2.3", false);
    expect(await why(hub)).toContain("already released");
  });
  test("when the module's index has the version", async () => {
    const hub = new FakeHub();
    hub.add("aws", false, { "index.yaml": 'releases:\n  "1.2.3": {}\n' });
    expect(await why(hub, { ...rules, module: "aws" })).toContain("already in the published index");
  });
  test("without a key, or with one main does not list", async () => {
    expect(await why(new FakeHub(), rules, { path: "/no/key" })).toContain("there is no release key at /no/key");
    expect(await why(new FakeHub(), rules, mine, key().signers)).toContain("is not in tools/release-mac/allowed-signers");
    expect(await why(new FakeHub(), rules, mine, `# ${k.publicKey}\n`)).toContain("is not in tools/release-mac/allowed-signers");
  });
});

describe("the upload", () => {
  const dir = temp();
  for (const f of ["thing-1.2.3.bin", MANIFEST, SIGNATURE]) writeFileSync(join(dir, f), `new ${f}`);
  test("makes a draft, publishes nothing, and sends the manifest last", async () => {
    const hub = new FakeHub();
    await upload(hub, rules, "engine/v1.2.3", "1.2.3", dir);
    expect(hub.log).toEqual(["draft engine/v1.2.3", "upload thing-1.2.3.bin", `upload ${MANIFEST}`, `upload ${SIGNATURE}`]);
    expect(hub.all[0].draft).toBe(true);
  });
  test("replaces what an earlier try left on the draft", async () => {
    const hub = new FakeHub();
    hub.add("engine/v1.2.3", true, { "thing-1.2.3.bin": "old" });
    await upload(hub, rules, "engine/v1.2.3", "1.2.3", dir);
    expect(hub.names("engine/v1.2.3")).toEqual([MANIFEST, SIGNATURE, "thing-1.2.3.bin"]);
  });
  test("never touches a published release", async () => {
    const hub = new FakeHub();
    hub.add("engine/v1.2.3", false, { "thing-1.2.3.bin": "released" });
    expect(upload(hub, rules, "engine/v1.2.3", "1.2.3", dir)).rejects.toThrow("already released");
    expect(hub.log).toEqual([]);
  });
});

test("files kept from an earlier build are used only if they are whole and this commit's", async () => {
  const dir = temp();
  writeFileSync(join(dir, "thing-1.2.3.bin"), "hello\n");
  const m = await Bun.file(join(import.meta.dir, "fixtures/mac-build.json")).json();
  m.files[0].sha256 = "5891b5b522d5df086d0ff0b110fbd9d21bb4fc7163af34d08286a2e846f6be03";
  writeFileSync(join(dir, MANIFEST), JSON.stringify(m));
  const want = { repository: "doze-dev/example", tag: "engine/v1.2.3", version: "1.2.3", commit: COMMIT, files: ["thing-1.2.3.bin"], checks: ["it runs"] };
  expect(kept(dir, want)?.tag).toBe("engine/v1.2.3");
  expect(kept(dir, { ...want, commit: OTHER })).toBeUndefined();
  // A dry run's go on as a dry run and as nothing else.
  expect(kept(dir, want, true)).toBeUndefined();
  writeFileSync(join(dir, MANIFEST), JSON.stringify({ ...m, dryRun: true }));
  expect(kept(dir, want, true)?.dryRun).toBe(true);
  expect(kept(dir, { ...want, commit: OTHER }, true)).toBeUndefined();
  expect(kept(dir, want)).toBeUndefined();
  writeFileSync(join(dir, MANIFEST), JSON.stringify(m));
  writeFileSync(join(dir, "thing-1.2.3.bin"), "hullo\n");
  expect(kept(dir, want)).toBeUndefined();
  expect(kept(temp(), want)).toBeUndefined();
});

describe("a program", () => {
  test("says its oldest macOS and that it is signed", () => {
    expect(program(machO([26, 0]))).toEqual({ minos: "26.0", sdk: "27.3", signed: true });
    expect(unfit("p", machO([26, 0]), "26.0")).toEqual([]);
    expect(unfit("p", machO([11, 0]), "26.0")).toEqual([]);
  });
  test("is unfit for a newer macOS than before, unsigned, for Intel, or not a program", () => {
    expect(unfit("p", machO([27, 0]), "26.0")).toEqual(["p needs macOS 27.0; a release's may need 26.0 at most"]);
    expect(unfit("p", machO([11, 0], false), "26.0")).toEqual(["p has no code signature"]);
    expect(unfit("p", machO([11, 0], true, 0x01000007), "26.0")[0]).toContain("not an arm64 program");
    expect(unfit("p", Buffer.from("#!/bin/sh\n"), "26.0")[0]).toContain("not a 64-bit Mach-O");
    expect(unfit("p", machO([11, 0]).subarray(0, 40), "26.0")[0]).toContain("run past its end");
  });
  test("may not hold a path under the owner's home", () => {
    expect(personalPaths(Buffer.from("\0/Users/someone/.cargo\0"), "/Users/someone")).toBe(true);
    expect(personalPaths(Buffer.from("\0/private/var/folders/x/cargo\0"), "/Users/someone")).toBe(false);
  });
});
