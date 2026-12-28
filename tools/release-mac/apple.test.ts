// Apple's part without Apple: who signs and when, what a signature must say, and every end a submission can come to.
import { afterAll, describe, expect, spyOn, test } from "bun:test";
import { copyFileSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { asOwner, doubts, faults, identity, laidOut, notarise, signer, signing } from "./apple";
import { FakeApple, SHA1, TEAM, temp } from "./fake";
import { MANIFEST, type MacBuild, parse } from "./manifest";
import type { Program } from "./rules";

const quiet = spyOn(console, "log").mockImplementation(() => {});
afterAll(() => quiet.mockRestore());

const VM = "com.apple.security.virtualization";
const names = { identity: TEAM, profile: "notary" };
const manifest = (apple?: MacBuild["apple"]): MacBuild => ({ ...parse(readFileSync(join(import.meta.dir, "fixtures/mac-build.json"), "utf8")), apple });
const upload = { sign: false, upload: true };

describe("who signs", () => {
  test("nobody, unless --sign or an upload of a product with a team asks; nothing of Apple's is run then", () => {
    const apple = new FakeApple();
    expect(signing(apple.run, { sign: false, upload: false }, TEAM, undefined, names)).toEqual({ why: [] });
    expect(signing(apple.run, upload, undefined, undefined, names)).toEqual({ why: [] });
    expect(signing(apple.run, upload, undefined, manifest(), names)).toEqual({ why: [] });
    expect(apple.log).toEqual([]);
  });
  test("the one certificate, by its team or its SHA-1, not by a person's name; the recipe's team when none is given", () => {
    const { run } = new FakeApple();
    for (const wanted of [TEAM, SHA1, SHA1.toLowerCase(), undefined]) expect(identity(run, wanted, TEAM)).toEqual({ sha1: SHA1, team: TEAM });
    expect(identity(run, "A Person", TEAM)).toContain("no valid \"Developer ID Application\" certificate");
  });
  test("a certificate in two keychains is one; two certificates are not", () => {
    const apple = new FakeApple();
    apple.certificates.push(apple.certificates[0]);
    expect(identity(apple.run, TEAM)).toEqual({ sha1: SHA1, team: TEAM });
    apple.certificates.push({ ...apple.certificates[0], sha1: "B2".repeat(20) });
    expect(identity(apple.run, TEAM)).toContain("names 2 certificates");
    expect(identity(apple.run, SHA1)).toEqual({ sha1: SHA1, team: TEAM });
  });
  test("refused before the build, with what to type, and no name of a person", () => {
    const apple = new FakeApple();
    expect(identity(apple.run, undefined)).toContain("security find-identity -v -p codesigning");
    expect(identity(apple.run, TEAM, "ZZZZZ99999")).toContain(`of team ${TEAM}, and recipe.ts says releases are signed by ZZZZZ99999`);
    apple.certificates = [{ sha1: SHA1, title: `Apple Development: A Person (${TEAM})` }];
    const { why } = signing(apple.run, upload, TEAM, undefined, { identity: "A Person" });
    expect(why).toHaveLength(2);
    expect(why[0]).toContain("no valid \"Developer ID Application\" certificate");
    expect(why[1]).toContain("xcrun notarytool store-credentials notary");
    expect(why.join()).not.toContain("A Person");
  });
  test("a login that Apple does not take is known before the build, and nothing was sent", () => {
    const apple = new FakeApple();
    apple.profiles = [];
    expect(signing(apple.run, upload, TEAM, undefined, names).why.join()).toContain("No Keychain password item found");
    expect(apple.asked("notarytool").map((c) => c[0])).toEqual(["history"]);
  });
});

describe("files from an earlier run", () => {
  test("ad hoc ones, or another team's, are signed anew", () => {
    for (const earlier of [manifest(), manifest({ team: "ZZZZZ99999" })]) expect(signing(new FakeApple().run, upload, TEAM, earlier, names).who?.team).toBe(TEAM);
  });
  test("signed ones are kept, and need only the login", () => {
    const apple = new FakeApple();
    expect(signing(apple.run, upload, TEAM, manifest({ team: TEAM }), names)).toEqual({ who: undefined, why: [] });
    expect(apple.asked("security")).toEqual([]);
  });
  test("accepted ones need nothing of Apple's", () => {
    const apple = new FakeApple();
    expect(signing(apple.run, upload, TEAM, manifest({ team: TEAM, submission: "x", accepted: "y" }), {})).toEqual({ who: undefined, why: [] });
    expect(apple.log).toEqual([]);
  });
  test("--sign asks for the certificate and the login of a product with no team yet", () => {
    expect(signing(new FakeApple().run, { sign: true, upload: false }, undefined, manifest(), names)).toEqual({ who: { sha1: SHA1, team: TEAM }, why: [] });
  });
  test("what --sign made is notarised though the recipe names no team yet", () => {
    expect(signing(new FakeApple().run, upload, undefined, manifest({ team: TEAM }), {}).why.join()).toContain("DOZE_RELEASE_NOTARY_PROFILE is not set");
  });
});

describe("a signature", () => {
  const plist = join(temp(), "ent.plist");
  writeFileSync(plist, `<plist><dict><key>${VM}</key><true/></dict></plist>`);
  const vmm: Program = { name: "doze-vmm", bytes: Buffer.from("program"), newestMacos: "26.0", identifier: "dev.doze.vmm", entitlements: [VM] };
  const plain: Program = { ...vmm, name: "dzc", identifier: "dev.doze.dzc", entitlements: undefined };
  /** The program signed, and what is wrong with it for `team`. */
  function signed(apple: FakeApple, p: Program, team: string | undefined, how: { by?: string; as?: string; with?: string } = {}) {
    const [path] = laidOut([p], temp());
    signer(apple.run, how.by === undefined ? undefined : { sha1: SHA1, team: how.by }).sign(path, how.as ?? p.identifier, how.with);
    return faults(apple.run, p, path, team);
  }
  test("by the team, with everything it needs", () => {
    const apple = new FakeApple();
    expect(signed(apple, vmm, TEAM, { by: TEAM, with: plist })).toEqual([]);
    expect(signed(apple, plain, TEAM, { by: TEAM })).toEqual([]);
    expect(apple.asked("codesign")[0].slice(0, -1)).toEqual(["--force", "--options", "runtime", "--identifier", vmm.identifier, "--entitlements", plist, "--timestamp", "--sign", SHA1]);
  });
  test("ad hoc, with no timestamp asked for", () => {
    const apple = new FakeApple();
    expect(signed(apple, vmm, undefined, { with: plist })).toEqual([]);
    expect(apple.asked("codesign")[0]).not.toContain("--timestamp");
    expect(apple.asked("codesign")[0]).toContain("-");
  });
  test("each thing that is wrong is named", () => {
    const by = (spoil: FakeApple["spoil"]) => Object.assign(new FakeApple(), { spoil });
    const ok = new FakeApple();
    expect(signed(ok, plain, TEAM).join()).toContain("its team is not set");
    expect(signed(ok, plain, undefined, { by: TEAM })).toEqual(["dzc: it is not signed ad hoc"]);
    expect(signed(ok, plain, TEAM, { by: TEAM, as: "a.out" })).toEqual(["dzc: its identifier is a.out, not dev.doze.dzc"]);
    expect(signed(ok, plain, TEAM, { by: TEAM, with: plist })).toEqual([`dzc: its entitlements are ${VM}, not none`]);
    expect(signed(ok, vmm, TEAM, { by: TEAM })).toEqual([`doze-vmm: its entitlements are none, not ${VM}`]);
    expect(signed(by((s) => void (s.runtime = false)), plain, TEAM, { by: TEAM })).toEqual(["dzc: it has no hardened runtime"]);
    expect(signed(by((s) => void (s.timestamp = false)), plain, TEAM, { by: TEAM })).toEqual(["dzc: it has no secure timestamp"]);
    expect(signed(by((s) => void (s.title = `Apple Development: A Person (${TEAM})`)), plain, TEAM, { by: TEAM })[0]).toContain("not signed with a Developer ID");
    expect(faults(ok.run, plain, laidOut([plain], temp())[0])[0]).toContain("not signed at all");
    expect(() => signed(Object.assign(new FakeApple(), { certificates: [] }), plain, TEAM, { by: TEAM })).toThrow("no identity found");
  });
  describe("that fails keeps the build", () => {
    const CLOCK = "x: The timestamp service is not available.";
    const DENIED = "x: errSecInternalComponent";
    /** Signs with codesign failing as given, and answers what it asks with `answers`. */
    function stumble(stumbles: string[], answers: boolean[] = [], who: { sha1: string; team: string } | null = { sha1: SHA1, team: TEAM }) {
      const apple = Object.assign(new FakeApple(), { stumbles });
      const [path] = laidOut([plain], temp());
      const pauses: number[] = [];
      const sign = () => signer(apple.run, who ?? undefined, { pause: (ms) => void pauses.push(ms), again: () => answers.shift() ?? false }).sign(path, plain.identifier);
      return { sign, pauses, wrong: () => faults(apple.run, plain, path, who?.team) };
    }
    test("Apple's clock is asked again by itself, three times", () => {
      const s = stumble([CLOCK, CLOCK, CLOCK]);
      s.sign();
      expect(s.pauses).toHaveLength(3);
      expect(s.wrong()).toEqual([]);
      expect(stumble([CLOCK, CLOCK, CLOCK, CLOCK]).sign).toThrow("timestamp service is not available");
    });
    test("after a denied prompt the person is asked, as often as they say yes", () => {
      const s = stumble([DENIED, DENIED], [true, true]);
      s.sign();
      expect(s.wrong()).toEqual([]);
      expect(s.pauses).toEqual([]);
      expect(stumble([DENIED, DENIED], [true, false]).sign).toThrow(/errSecInternalComponent[^]*it needs "Allow"/);
    });
    test("ad hoc, nobody is asked", () => {
      const answers = [true];
      expect(stumble([DENIED], answers, null).sign).toThrow("codesign could not sign");
      expect(answers).toEqual([true]);
    });
  });
  // The stand-in words things as codesign did when it was written. Ad hoc, the real one can be asked.
  test.if(process.platform === "darwin")("ad hoc, by this Mac's own codesign", () => {
    const program = join(temp(), "true");
    copyFileSync("/usr/bin/true", program);
    expect(faults(asOwner, plain, program).join()).toContain("it is not signed ad hoc");
    signer(asOwner).sign(program, vmm.identifier, plist);
    expect(faults(asOwner, vmm, program)).toEqual([]);
    expect(faults(asOwner, plain, program).join()).toContain(VM);
    expect(faults(asOwner, vmm, program, TEAM).join("\n")).toMatch(/its team is not set[^]*Developer ID[^]*secure timestamp/);
    writeFileSync(program, "x", { flag: "r+" });
    expect(faults(asOwner, vmm, program).join()).toContain("not valid");
  });
});

describe("right before the upload", () => {
  const thing: Program = { name: "thing", bytes: Buffer.from("program"), newestMacos: "26.0", identifier: "dev.doze.thing" };
  const pauses: number[] = [];
  function asked(apple: FakeApple, sign = true, team = TEAM) {
    const [path] = laidOut([thing], temp());
    if (sign) signer(apple.run, { sha1: SHA1, team: TEAM }).sign(path, thing.identifier);
    pauses.length = 0;
    return doubts(apple.run, [{ ...thing, bytes: readFileSync(path) }], team, (ms) => void pauses.push(ms));
  }
  test("Apple is asked about the programs themselves", () => {
    const apple = new FakeApple();
    expect(asked(apple)).toEqual([]);
    expect(apple.asked("codesign").at(-1)?.slice(0, -1)).toEqual(["--verify", "--strict", "--check-notarization", "-R=notarized"]);
  });
  test("an answer that has not spread yet is waited for, not for ever", () => {
    expect(asked(Object.assign(new FakeApple(), { unknown: 2 }))).toEqual([]);
    expect(pauses).toHaveLength(2);
    expect(asked(Object.assign(new FakeApple(), { unknown: 3 })).join()).toContain("thing: Apple does not confirm that it is notarised");
  });
  test("a program that is not signed, or by another team, is refused without asking", () => {
    const apple = new FakeApple();
    expect(asked(apple, false).join()).toContain("not signed at all");
    expect(asked(apple, true, "ZZZZZ99999").join()).toContain(`its team is ${TEAM}, not ZZZZZ99999`);
    expect(apple.asked("codesign").flat()).not.toContain("--check-notarization");
  });
});

describe("Apple's yes", () => {
  const programs = () => ["doze-vmm", "a, b"].map((name) => ({ name, bytes: Buffer.from(name), newestMacos: "26.0", identifier: name }));
  function files(apple: MacBuild["apple"] = { team: TEAM }) {
    const dir = temp();
    writeFileSync(join(dir, MANIFEST), JSON.stringify(manifest(apple)));
    const saved = () => parse(readFileSync(join(dir, MANIFEST), "utf8"));
    return { dir, saved, ask: (a: FakeApple) => notarise(a.run, dir, saved(), programs, "notary") };
  }
  const ID = "00000000-0000-4000-8000-000000000001";
  test("is written down, with the submission; every program was sent", () => {
    const [apple, f] = [new FakeApple(), files()];
    f.ask(apple);
    expect(f.saved().apple).toEqual({ team: TEAM, submission: ID, accepted: expect.stringMatching(/^2\d{3}-.*Z$/) });
    expect(apple.sent).toEqual([["a-b", "doze-vmm"]]);
    expect(apple.asked("notarytool").map((c) => c[0])).toEqual(["submit", "wait", "info"]);
  });
  test("once there, is not asked for again", () => {
    const [apple, f] = [new FakeApple(), files()];
    f.ask(apple);
    apple.log = [];
    f.ask(apple);
    expect(apple.log).toEqual([]);
  });
  test("not there yet: the next run asks after the same submission", () => {
    const [apple, f] = [Object.assign(new FakeApple(), { answered: false }), files()];
    expect(() => f.ask(apple)).toThrow("Apple has not answered yet (In Progress)");
    expect(f.saved().apple).toEqual({ team: TEAM, submission: ID });
    apple.answered = true;
    f.ask(apple);
    expect(apple.sent).toHaveLength(1);
    expect(f.saved().apple?.accepted).toBeDefined();
  });
  test.each(["Invalid", "Rejected"])("%s: Apple's log is shown, and nothing says accepted", (verdict) => {
    const [apple, f] = [Object.assign(new FakeApple(), { verdict }), files()];
    expect(() => f.ask(apple)).toThrow("does not include a secure timestamp");
    expect(f.saved().apple).toEqual({ team: TEAM });
  });
  test("a submission that did not arrive is made again", () => {
    const [apple, f] = [Object.assign(new FakeApple(), { profiles: [] }), files()];
    expect(() => f.ask(apple)).toThrow("Apple did not take the programs");
    expect(f.saved().apple).toEqual({ team: TEAM });
  });
  test("is not for programs signed ad hoc", () => {
    const apple = new FakeApple();
    expect(() => notarise(apple.run, temp(), manifest(), programs, "notary")).toThrow("signed ad hoc");
    expect(apple.log).toEqual([]);
  });
});
