// Publishing: only what was built, all of it, once; and a release that stopped half way is still a draft.
import { describe, expect, test } from "bun:test";
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { COMMIT, FakeHub, temp } from "./fake";
import { put } from "./github";
import { indexRefusal, release, rolling } from "./publish";

const TAG = "engine/v1.2.3";
const how = { tag: TAG, commit: COMMIT, title: "t", notes: "n", latest: true };
const folder = (files: Record<string, string>) => {
  const dir = join(temp(), "dist");
  mkdirSync(dir);
  for (const [name, text] of Object.entries(files)) writeFileSync(join(dir, name), text);
  return dir;
};
const hubWith = (draft?: Record<string, string>) => {
  const hub = new FakeHub();
  hub.tags.set(TAG, COMMIT);
  if (draft) hub.add(TAG, true, draft);
  return hub;
};

describe("a tag's release", () => {
  const dir = folder({ mac: "mac", linux: "linux" });
  test("the Mac's draft gets the rest and is published last", async () => {
    const hub = hubWith({ mac: "mac" });
    await release(hub, dir, how);
    expect(hub.log).toEqual(["upload linux", `publish ${TAG}`]);
  });
  test("what somebody added to the draft is taken out, what they changed is put back", async () => {
    const hub = hubWith({ mac: "changed", "extra.sh": "x" });
    await release(hub, dir, how);
    expect(hub.names(TAG)).toEqual(["linux", "mac"]);
    expect(hub.bytes.get(hub.all[0].assets.find((a) => a.name === "mac")!.id)!.toString()).toBe("mac");
  });
  test("a published release is never changed; the same files again are fine", async () => {
    const hub = hubWith();
    hub.add(TAG, false, { mac: "mac", linux: "other" });
    expect(release(hub, dir, how)).rejects.toThrow("a published release is never changed");
    const same = hubWith();
    same.add(TAG, false, { mac: "mac", linux: "linux" });
    expect(await release(same, dir, how)).toContain("already published with these files");
    expect([...hub.log, ...same.log]).toEqual([]);
  });
  test("an upload that will not go leaves a draft", async () => {
    const hub = hubWith({ mac: "mac" });
    const r = hub.all[0];
    hub.failing.set("linux", 3);
    expect(put(hub, TAG, r, join(dir, "linux"), { wait: async () => {} })).rejects.toThrow("the connection was lost");
    await Bun.sleep(1);
    expect(r.draft).toBe(true);
    hub.failing.set("linux", 2);
    await put(hub, TAG, r, join(dir, "linux"), { wait: async () => {} });
    expect(hub.names(TAG)).toEqual(["linux", "mac"]);
  });
  test("a draft made just now, which the list does not show yet, is waited for; one that is gone is not", async () => {
    const hub = hubWith({ mac: "mac" });
    const r = structuredClone(hub.all[0]);
    let waited = 0;
    const wait = async (ms: number) => void (waited += ms);
    hub.slow = 4;
    await put(hub, TAG, r, join(dir, "linux"), { wait });
    expect(hub.names(TAG)).toEqual(["linux", "mac"]);
    expect(waited).toBe(12_000);
    await hub.deleteDraft(r);
    await expect(put(hub, TAG, r, join(dir, "linux"), { wait })).rejects.toThrow("is gone");
    expect(waited).toBe(42_000);
  });
  test("a tag moved meanwhile leaves a draft", async () => {
    const hub = hubWith({ mac: "mac" });
    hub.tags.set(TAG, "2".repeat(40));
    expect(release(hub, dir, how)).rejects.toThrow("stays a draft");
    await Bun.sleep(1);
    expect(hub.log).not.toContain(`publish ${TAG}`);
  });
  test("a file changed between the upload and the publishing leaves a draft", async () => {
    const hub = hubWith({ mac: "mac" });
    const upload = hub.upload;
    hub.upload = async (r, p) => {
      await upload(r, p);
      hub.all[0].assets.find((a) => a.name === "mac")!.digest = "sha256:other";
    };
    expect(release(hub, dir, how)).rejects.toThrow("is not what was built; it stays a draft");
    await Bun.sleep(1);
    expect(hub.all[0].draft).toBe(true);
  });
  test("nothing is put on a release published by somebody meanwhile", async () => {
    const hub = hubWith({ mac: "mac" });
    const r = structuredClone(hub.all[0]);
    hub.all[0].draft = false;
    expect(put(hub, TAG, r, join(dir, "linux"))).rejects.toThrow("is published: nothing in it is changed");
  });
});

const fixture = (name: string) => readFileSync(join(import.meta.dir, "fixtures", name), "utf8");
const [published, next] = [fixture("index-published.yaml"), fixture("index-next.yaml")];

describe("a module's index", () => {
  test("takes a new version, with every older one as it was", () => {
    expect(indexRefusal(published, next, "0.3.16")).toBeUndefined();
    expect(indexRefusal(undefined, next, "0.3.16")).toBeUndefined();
  });
  test("never takes a published version again", () => expect(indexRefusal(published, next, "0.3.15")).toContain("already in the published index"));
  test("never loses or changes an older version", () => {
    expect(indexRefusal(next.replaceAll("0.3.16", "0.3.17"), next, "0.3.16")).toContain("drops or changes 0.3.17");
    expect(indexRefusal(published, next.replace("0014\n", "9914\n"), "0.3.16")).toContain("drops or changes 0.3.14");
  });
  test("must hold the version", () => expect(indexRefusal(published, published, "0.3.16")).toContain("no version 0.3.16"));
});

describe("a module's rolling release", () => {
  const tag = "module/aws/v0.3.16";
  const dir = folder({ "aws-plugin-0.3.16-aarch64-apple-darwin.tar.gz": "a", "index.yaml": next, "meta.yaml": "m" });
  const what = { tag, commit: COMMIT, module: "aws", version: "0.3.16", dropDraft: true, notes: "n" };
  const setUp = () => {
    const hub = new FakeHub();
    hub.tags.set(tag, COMMIT);
    hub.add("aws", false, { "index.yaml": published, "meta.yaml": "old", "aws-plugin-0.3.15-aarch64-apple-darwin.tar.gz": "old" });
    hub.add(tag, true, { "doze-module-aws-aarch64-apple-darwin": "a" });
    const read = async (a: { id: number }) => hub.bytes.get(a.id)!.toString();
    return { hub, go: (over = {}) => rolling(hub, dir, { ...what, ...over }, read) };
  };
  test("archives first, index.yaml last, then the draft goes; older archives stay", async () => {
    const { hub, go } = setUp();
    await go();
    expect(hub.log).toEqual(["upload aws-plugin-0.3.16-aarch64-apple-darwin.tar.gz", "delete meta.yaml", "upload meta.yaml", "delete index.yaml", "upload index.yaml", `delete draft ${tag}`]);
    expect(hub.names("aws")).toContain("aws-plugin-0.3.15-aarch64-apple-darwin.tar.gz");
  });
  test("run again after it finished, it changes nothing", async () => {
    const { hub, go } = setUp();
    await go();
    hub.log = [];
    await go();
    expect(hub.log).toEqual([]);
  });
  test("a version already published, or a moved tag, stops it before anything is uploaded", async () => {
    const one = setUp();
    expect(one.go({ version: "0.3.15" })).rejects.toThrow("already in the published index");
    const two = setUp();
    two.hub.tags.set(tag, "2".repeat(40));
    expect(two.go()).rejects.toThrow("no longer names");
    await Bun.sleep(1);
    expect([...one.hub.log, ...two.hub.log]).toEqual([]);
  });
});
