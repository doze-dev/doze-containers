// Apple's part of a release: the programs signed with the owner's Developer ID, and Apple's yes to them (notarisation).
//
// The build never signs and never knows who will. release-mac.ts asks here, once the programs are built and before they
// are packed, and these commands alone run with the owner's own HOME, where their keychain is. Two names come from the
// owner's shell. Files and messages of ours repeat the team id, and neither the certificate holder's name nor the login's:
//
//   DOZE_RELEASE_IDENTITY         the certificate: its team id or its SHA-1 (default: the recipe's `team`)
//   DOZE_RELEASE_NOTARY_PROFILE   what `xcrun notarytool store-credentials` was told to call the login
//
// They are not xtask's DOZE_SIGN_ID on purpose: that one, left in a shell, would sign every build made from it.
//
// A program on its own, or in a .tar.gz, cannot carry Apple's ticket as an app does. Apple is sent the programs in a zip,
// keeps the answer by their hashes, and a Mac asks for it online.
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { type MacBuild, write } from "./manifest";
import type { Program } from "./rules";

export type Answer = { code: number; out: string; err: string };
/** Runs one of Apple's commands. `show`: what it prints goes to the terminal as it comes. */
export type Run = (cmd: string[], show?: boolean) => Answer;

/** The real one. Nothing of the owner's shell but who they are and where their home is. */
export const asOwner: Run = (cmd, show = false) => {
  const env: Record<string, string> = { PATH: "/usr/bin:/bin:/usr/sbin:/sbin", LANG: "en_US.UTF-8" };
  for (const k of ["HOME", "USER", "LOGNAME", "TMPDIR"]) if (process.env[k]) env[k] = process.env[k] as string;
  const r = Bun.spawnSync(cmd, { env, stdin: "ignore", stdout: show ? "inherit" : "pipe", stderr: show ? "inherit" : "pipe" });
  return { code: r.exitCode, out: r.stdout?.toString() ?? "", err: r.stderr?.toString() ?? "" };
};

/** A certificate by its SHA-1, which names one and says nothing about a person, and its team. */
export type Identity = { sha1: string; team: string };

const FIND = "security find-identity -v -p codesigning";

/** The one Developer ID Application certificate `wanted` names, with its private key in the keychain; or why not. */
export function identity(run: Run, wanted: string | undefined, team?: string): Identity | string {
  const name = wanted || team;
  if (!name) return `which certificate signs? Set DOZE_RELEASE_IDENTITY to its team id, the ten characters in brackets that this prints: ${FIND}`;
  const all = [...run(FIND.split(" ")).out.matchAll(/^\s*\d+\) ([0-9A-F]{40}) "Developer ID Application: .*\(([A-Z0-9]{10})\)"/gm)].map(([, sha1, team]) => ({ sha1, team }));
  // One certificate in two keychains is listed twice.
  const found = all.filter((c, i) => (c.sha1 === name.toUpperCase() || c.team === name) && all.findIndex((d) => d.sha1 === c.sha1) === i);
  if (found.length === 0) return `the keychain has no valid "Developer ID Application" certificate with its private key that DOZE_RELEASE_IDENTITY${wanted ? "" : ` (not set, so ${team})`} names. What it has: ${FIND}`;
  if (found.length > 1) return `DOZE_RELEASE_IDENTITY names ${found.length} certificates: set it to the SHA-1 of one, as this prints: ${FIND}`;
  if (team && found[0].team !== team) return `DOZE_RELEASE_IDENTITY names a certificate of team ${found[0].team}, and recipe.ts says releases are signed by ${team}`;
  return { sha1: found[0].sha1, team: found[0].team };
}

/** Why Apple would not take a submission; nothing when it would. It logs in and asks for the list of earlier submissions:
 * only Apple can say whether the login still holds and the agreements are signed. Nothing of the release is sent. */
export function loginRefusal(run: Run, profile: string | undefined): string | undefined {
  const store = "xcrun notarytool store-credentials notary --apple-id <your Apple ID> --team-id <team id>";
  if (!profile) return `DOZE_RELEASE_NOTARY_PROFILE is not set: it is the name the notary login was stored under. To store one: ${store}`;
  const r = run(["xcrun", "notarytool", "history", "--keychain-profile", profile, "--output-format", "json"]);
  return r.code === 0 ? undefined : `Apple's notary service was not reached with the login DOZE_RELEASE_NOTARY_PROFILE names. It said:\n${words(r)}\nTo store the login again: ${store}`;
}

/** Who signs in this run, and why it may not begin: known before the build, so an hour is not spent on files that cannot
 * be signed or that Apple would not take. `earlier`: this tag's whole files from a run before. Signed ones are not built or
 * signed again; ad hoc ones never stand in for them. */
export function signing(run: Run, ask: { sign: boolean; upload: boolean }, team: string | undefined, earlier: MacBuild | undefined, names: { identity?: string; profile?: string }): { who?: Identity; why: string[] } {
  // Files that --sign made stay what they are in an upload, even while the recipe names no team.
  if (!ask.sign && !(ask.upload && (team || earlier?.apple))) return { why: [] };
  const done = earlier?.apple && (!team || earlier.apple.team === team) ? earlier.apple : undefined;
  const who = done ? undefined : identity(run, names.identity, team);
  const login = done?.accepted ? undefined : loginRefusal(run, names.profile);
  const why = [typeof who === "string" ? who : undefined, login].filter((w) => w !== undefined);
  return typeof who === "string" ? { why } : { who, why };
}

const words = (r: Answer) => (r.err.trim() || r.out.trim() || `nothing, and ended with ${r.code}`).split("\n").map((l) => `    ${l}`).join("\n");

/** Signs a program in place: with the hardened runtime always, so that what is tried ad hoc behaves as what is released. */
export type Signer = { team?: string; sign(program: string, identifier: string, entitlements?: string): void };

/** How the signer waits and asks: the tests' own there. */
export type Patience = { pause(ms: number): void; again(): boolean };
const patience: Patience = {
  pause: (ms) => Bun.sleepSync(ms),
  // Without a terminal nobody can answer, so nobody is asked.
  again: () => process.stdin.isTTY === true && confirm("The build is still here. Try to sign again?"),
};

/** A signature that fails does not throw the build away: Apple's clock is asked a few times, and for the rest (a prompt
 * that was denied or missed, a locked keychain) the person is asked, while what was built waits. */
export const signer = (run: Run, who?: Identity, { pause, again }: Patience = patience): Signer => ({
  team: who?.team,
  sign(program, identifier, entitlements) {
    const command = ["codesign", "--force", "--options", "runtime", "--identifier", identifier, ...(entitlements ? ["--entitlements", entitlements] : []), ...(who ? ["--timestamp"] : []), "--sign", who?.sha1 ?? "-", program];
    for (let tries = 1; ; tries++) {
      const r = run(command);
      if (r.code === 0) return;
      const why = `codesign could not sign ${identifier}. It said:\n${words(r)}`;
      if (who && /timestamp/i.test(r.err) && tries < 4) {
        console.log(`${why}\nApple's timestamp server is asked again in 15 s (${tries} of 3)`);
        pause(15_000);
        continue;
      }
      console.log(why);
      if (!who || !again()) throw new Error(`${why}\nThe build was not kept. If macOS asked for the key, it needs "Allow"; the keychain has to be unlocked, and the Mac online.`);
      tries = 0;
    }
  },
});

/** Why a program's signature is not the one it should have; empty when it is. Without a team: ad hoc. */
export function faults(run: Run, p: Program, path: string, team?: string): string[] {
  const valid = run(["codesign", "--verify", "--strict", path]);
  if (valid.code !== 0) return [`${p.name}: its signature is not valid:\n${words(valid)}`];
  // codesign describes a signature on its standard error, and prints the entitlements on its standard output.
  const said = run(["codesign", "--display", "--verbose=4", path]).err;
  const line = (key: string) => new RegExp(`^${key}=(.*)$`, "m").exec(said)?.[1];
  const flags = /^CodeDirectory .*flags=0x[0-9a-f]+\((.*?)\)/m.exec(said)?.[1].split(",") ?? [];
  const has = [...run(["codesign", "--display", "--entitlements", "-", "--xml", path]).out.matchAll(/<key>(.*?)<\/key>/g)].map((m) => m[1]).sort();
  const should = [...(p.entitlements ?? [])].sort();
  const out: string[] = [];
  if (!flags.includes("runtime")) out.push("it has no hardened runtime");
  if (line("Identifier") !== p.identifier) out.push(`its identifier is ${line("Identifier")}, not ${p.identifier}`);
  if (has.join() !== should.join()) out.push(`its entitlements are ${has.join(", ") || "none"}, not ${should.join(", ") || "none"}`);
  if (!team) {
    if (!flags.includes("adhoc")) out.push("it is not signed ad hoc");
  } else {
    if (line("TeamIdentifier") !== team) out.push(`its team is ${line("TeamIdentifier")}, not ${team}`);
    if (!line("Authority")?.startsWith("Developer ID Application: ")) out.push("it is not signed with a Developer ID Application certificate");
    // `Timestamp` is Apple's; a signature without one has `Signed Time`, by this Mac's clock.
    if (!line("Timestamp")) out.push("it has no secure timestamp");
  }
  return out.map((why) => `${p.name}: ${why}`);
}

/** The programs as files in `dir`, each under its own name: codesign and the notary read files. */
export function laidOut(programs: Program[], dir: string): string[] {
  mkdirSync(dir, { recursive: true });
  return programs.map((p) => {
    const path = join(dir, p.name.replace(/[^\w.-]+/g, "-"));
    writeFileSync(path, p.bytes, { mode: 0o755, flag: "wx" });
    return path;
  });
}

/** Why the programs may not be uploaded as signed by `team` and notarised; empty when they may. It asks about these very
 * bytes, on this Mac and online at Apple: mac-build.json beside them is not signed yet, so what it says of an earlier run proves nothing. */
export function doubts(run: Run, programs: Program[], team: string, pause: Patience["pause"] = patience.pause): string[] {
  const work = mkdtempSync(join(tmpdir(), "notarised."));
  try {
    const paths = laidOut(programs, work);
    return programs.flatMap((p, i) => {
      const wrong = faults(run, p, paths[i], team);
      if (wrong.length) return wrong;
      // A yes of a moment ago may not have reached the servers that answer this.
      for (let tries = 1; ; tries++) {
        const r = run(["codesign", "--verify", "--strict", "--check-notarization", "-R=notarized", paths[i]]);
        if (r.code === 0) return [];
        if (tries === 3) return [`${p.name}: Apple does not confirm that it is notarised:\n${words(r)}`];
        pause(15_000);
      }
    });
  } finally {
    rmSync(work, { recursive: true, force: true });
  }
}

/** Apple's yes to the programs in the files of `dir`, written into its mac-build.json; an error when it is a no, or not yet.
 * The submission is written down as soon as Apple has it, and the yes as soon as it is there, so a run that was cut short
 * at any point goes on from there. */
export function notarise(run: Run, dir: string, m: MacBuild, programs: () => Program[], profile: string): MacBuild {
  if (!m.apple) throw new Error("these files are signed ad hoc: there is nothing to ask Apple");
  if (m.apple.accepted) {
    console.log(`Apple accepted these files before (${m.apple.accepted}, submission ${m.apple.submission})`);
    return m;
  }
  const tool = (what: string[], show?: boolean) => run(["xcrun", "notarytool", ...what, "--keychain-profile", profile], show);
  const json = (r: Answer) => {
    try {
      return JSON.parse(r.out) as { id?: string; status?: string };
    } catch {
      return {};
    }
  };
  const now = (apple: MacBuild["apple"]) => write(dir, { ...m, apple });
  const { team } = m.apple;
  const again = "the same command goes on from here, without building or sending anything twice";
  let id = m.apple.submission;
  if (!id) {
    const work = mkdtempSync(join(tmpdir(), "notary."));
    try {
      laidOut(programs(), join(work, "programs"));
      const zip = join(work, `${m.tag.replaceAll("/", "-")}.zip`);
      const zipped = run(["ditto", "-c", "-k", join(work, "programs"), zip]);
      if (zipped.code !== 0) throw new Error(`ditto could not make the zip for Apple:\n${words(zipped)}`);
      console.log("\nsending the programs to Apple's notary service");
      const sent = tool(["submit", zip, "--output-format", "json"]);
      id = json(sent).id;
      if (sent.code !== 0 || !id) throw new Error(`Apple did not take the programs. Nothing was uploaded; ${again}. It said:\n${words(sent)}`);
    } finally {
      rmSync(work, { recursive: true, force: true });
    }
    now({ team, submission: id });
  }
  console.log(`submission ${id}: waiting for Apple's answer (minutes, as a rule; hours can happen to a new account). After Ctrl-C, ${again}`);
  tool(["wait", id], true);
  // `wait` prints for a person, and how it ends has not always told a yes from a no; `info` says which.
  const info = tool(["info", id, "--output-format", "json"]);
  const { status } = json(info);
  if (status === "Accepted") return now({ team, submission: id, accepted: new Date().toISOString().replace(/\.\d+Z$/, "Z") });
  if (status === "Invalid" || status === "Rejected") {
    const log = tool(["log", id]);
    now({ team });
    throw new Error(`Apple refused the programs (${status}). Nothing was uploaded. Its log:\n${log.out.trim() || words(log)}\nA mistake in the programs needs a new release. If it was something else, the same command asks Apple again, without building.`);
  }
  throw new Error(`Apple has not answered yet${status ? ` (${status})` : ""}. Nothing was uploaded; ${again}.${info.code === 0 ? "" : ` It said:\n${words(info)}`}`);
}
