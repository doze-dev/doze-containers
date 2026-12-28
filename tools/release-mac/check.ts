// The release workflow's look at what the Mac uploaded, on a Linux runner, before anything is published:
//
//   bun tools/release-mac/check.ts --tag engine/v0.1.11 --out DIR      (GH_TOKEN, GITHUB_SHA)
//
// It downloads the tag's draft release once, checks it, and leaves the files in DIR; the jobs after it use DIR's files
// and never read the draft again, so a draft edited after the check changes nothing. It fails, publishing nothing, when:
// the commit is not on main or the tag does not name it; the release is already published; there is no draft or no
// macOS file in it; mac-build.json is not signed by a key `allowed-signers` on main lists; it names another
// repository, tag, version or commit, or a dry run; a check the recipe needs is not in it; a file is missing, or not the
// size and sha256 it says; a program needs a newer macOS than before, or has no code signature; the recipe names an
// Apple team, and the manifest does not say that this team signed the programs and Apple accepted them. (Only a Mac can look
// into the signatures: the owner's did, before it signed the manifest.)
import { mkdirSync, readFileSync, rmSync, statSync } from "node:fs";
import { join } from "node:path";
import { github, type Hub } from "./github";
import { differences, MANIFEST, type MacBuild, mismatches, parse, SIGNATURE } from "./manifest";
import { unfit } from "./macho";
import { git } from "./preflight";
import { recipe } from "./recipe";
import type { Rules } from "./rules";
import { refused, SIGNERS } from "./signature";

export type Tagged = { tag: string; commit: string; onMain: boolean; signers: string; run?: string };

/** What to type when the Mac's files are not there. */
export function howTo(repository: string, tag: string, run?: string): string {
  return [
    "On the Mac, in a clean checkout of this repository:",
    "  git fetch origin --tags",
    `  git switch --detach ${tag}`,
    `  just release-mac ${tag} --upload`,
    "Then run this check, and what follows it, again (what is already built is kept):",
    `  gh run rerun ${run ?? "<this run's id>"} --failed -R ${repository}`,
  ].join("\n");
}

/** The checked files in `out`, or an error that says what is wrong. */
export async function check(hub: Hub, rules: Rules, at: Tagged, out: string): Promise<MacBuild> {
  const version = rules.version(at.tag);
  if (!version) throw new Error(`${at.tag} is not a tag this workflow releases`);
  if (!at.onMain) throw new Error(`${at.commit} is not on main: a release is cut from a commit on main`);
  const named = await hub.tagCommit(at.tag);
  if (named !== at.commit) throw new Error(`the tag ${at.tag} names ${named ?? "nothing"}, not this run's commit ${at.commit}`);
  const releases = await hub.releases(at.tag);
  if (releases.some((r) => !r.draft)) throw new Error(`${at.tag} is already released: a published release is never changed. Release a higher version.`);
  if (releases.length > 1) throw new Error(`there are ${releases.length} draft releases of ${at.tag}: delete the wrong ones by hand, then run this again`);
  const assets = releases[0]?.assets ?? [];
  const wanted = [MANIFEST, SIGNATURE, ...rules.files(version)];
  const missing = wanted.filter((n) => !assets.some((a) => a.name === n));
  if (missing.length) throw new Error(`${at.tag} has no macOS files from the owner's Mac yet, so nothing was published (missing: ${missing.join(", ")}).\n${howTo(rules.repository, at.tag, at.run)}`);

  rmSync(out, { recursive: true, force: true });
  mkdirSync(out, { recursive: true });
  try {
    for (const name of wanted) await hub.download(assets.find((a) => a.name === name)!, join(out, name));
    const text = readFileSync(join(out, MANIFEST), "utf8");
    // First the signature: until it holds, nothing the manifest says is worth reading.
    const why = refused(text, readFileSync(join(out, SIGNATURE), "utf8"), at.signers);
    if (why) throw new Error(`${MANIFEST} of ${at.tag}: ${why}. Nothing was published.`);
    const m = parse(text);
    const wrong = [
      ...mismatches(m, { repository: rules.repository, tag: at.tag, version, commit: at.commit, files: rules.files(version), checks: rules.checks, team: rules.team }).map((w) => `${MANIFEST}: ${w}`),
      ...differences(m, out),
    ];
    // Only files that are the signed ones are opened.
    if (!wrong.length) for (const p of rules.programs(out, version)) wrong.push(...unfit(p.name, p.bytes, p.newestMacos));
    if (wrong.length) throw new Error(`the macOS files of ${at.tag} are not what this release needs. Nothing was published.\n- ${wrong.join("\n- ")}`);
    return m;
  } catch (e) {
    // Nothing unchecked is left for a later step to pick up.
    rmSync(out, { recursive: true, force: true });
    throw e;
  }
}

/** The run's summary: where the files came from, in words. */
export function summary(m: MacBuild): string {
  return [
    `### macOS files of ${m.tag}`,
    "",
    `Built on ${m.builtOn}, not by GitHub, from commit ${m.commit} (${m.builtAt}). GitHub checked the owner's signature and each sha256; it did not see the build.`,
    "",
    m.apple ? `Signed by Apple team ${m.apple.team}${m.apple.accepted ? `, and notarised: submission ${m.apple.submission}, accepted ${m.apple.accepted}` : ", not notarised"}.` : "Signed ad hoc, not notarised.",
    "",
    "| File | Bytes | sha256 |",
    "|---|---:|---|",
    ...m.files.map((f) => `| \`${f.name}\` | ${f.bytes} | \`${f.sha256}\` |`),
    "",
    `Passed on the Mac: ${m.checks.map((c) => c.name).join("; ")}.`,
    "",
    `Tools: ${Object.entries(m.tools).map(([k, v]) => `${k} ${v}`).join("; ")}.`,
    "",
  ].join("\n");
}

export const flag = (name: string) => {
  const i = process.argv.indexOf(`--${name}`);
  const value = i < 0 ? undefined : process.argv[i + 1];
  if (!value) throw new Error(`--${name} needs a value`);
  return value;
};

/** `::error::` takes one line; %0A is GitHub's line break in it. */
export const annotate = (message: string) => console.log(process.env.GITHUB_ACTIONS ? `::error::${message.replaceAll("%", "%25").replaceAll("\n", "%0A")}` : message);

if (import.meta.main) {
  try {
    const commit = process.env.GITHUB_SHA ?? git(".", "rev-parse", "HEAD") ?? "";
    if (git(".", "fetch", "--quiet", "origin", "+refs/heads/main:refs/remotes/origin/main") === undefined) throw new Error("git fetch origin main failed");
    const m = await check(
      github(recipe.repository),
      recipe,
      {
        tag: flag("tag"),
        commit,
        onMain: git(".", "merge-base", "--is-ancestor", commit, "refs/remotes/origin/main") !== undefined,
        // From main as it is now, not from the tag: a key taken back stops working for old tags too.
        signers: git(".", "show", `refs/remotes/origin/main:${SIGNERS}`) ?? "",
        run: process.env.GITHUB_RUN_ID,
      },
      flag("out"),
    );
    console.log(summary(m));
    if (process.env.GITHUB_STEP_SUMMARY) await Bun.write(process.env.GITHUB_STEP_SUMMARY, (statSync(process.env.GITHUB_STEP_SUMMARY, { throwIfNoEntry: false })?.size ? await Bun.file(process.env.GITHUB_STEP_SUMMARY).text() : "") + summary(m));
  } catch (e) {
    annotate((e as Error).message);
    process.exit(1);
  }
}
