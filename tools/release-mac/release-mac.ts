// The macOS files of a release, built on the owner's Mac (GitHub rarely has a Mac runner free; owner 2026-12-24):
//
//   just release-mac engine/v0.1.11             build and check them; nothing leaves this Mac
//   just release-mac engine/v0.1.11 --upload    the same, then sign and put them on the tag's draft release
//   just release-mac --dry-run                  build and check HEAD, tag or not; can never be uploaded
//   just release-mac engine/v0.1.11 --sign      build and check them signed with the Developer ID and notarised; no upload
//   just release-mac --dry-run --sign           the same of HEAD, to try the certificate and the notary login
//
//   --key FILE   the release key (default: $DOZE_RELEASE_KEY, else ~/.ssh/doze-release)
//   --rebuild    build again, though target/release-mac has this tag's files already
//
// Once recipe.ts names the owner's Apple team, --upload signs the programs with their Developer ID and has Apple notarise
// them before anything is uploaded (apple.ts). Only --sign and --upload ever sign with it or ask Apple
// anything: any other run is ad hoc.
//
// It refuses unless the tree is clean, HEAD is the commit the tag names (here and on GitHub), and that commit is on
// origin/main; to upload, `cargo xtask mac-check --all` must have passed on that tree in this checkout. It builds in a fresh clone in a temporary folder, with a cargo home, a home and a target dir of its own
// and a listed environment (preflight.ts, `buildEnv`), and takes the folder away after. The results stay in
// target/release-mac/<tag>: the files, and mac-build.json, which names the tag, the commit, the tools, the checks that
// passed, and each file's size and sha256.
//
// It never publishes: the release workflow does, after check.ts has looked at what is here. Nor does it change a
// published release, or a version a module's index already has.
import { existsSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { constants, getPriority, setPriority } from "node:os";
import { join, resolve } from "node:path";
import { asOwner, doubts, faults, type Identity, laidOut, notarise, signer, signing } from "./apple";
import { github, type Hub, put, type Release } from "./github";
import { unfit } from "./macho";
import { BUILT_ON, differences, entry, MANIFEST, type MacBuild, mismatches, parse, SIGNATURE, TARGET, write } from "./manifest";
import { buildEnv, gather, git, refusals } from "./preflight";
import { recipe } from "./recipe";
import { Build, type Rules } from "./rules";
import { hasSigner, refused, sign, SIGNERS, unlocked } from "./signature";

const repo = resolve(import.meta.dir, "../..");

export type Args = { tag?: string; upload: boolean; dryRun: boolean; rebuild: boolean; sign: boolean; key?: string };

export function args(argv: string[]): Args {
  const out: Args = { upload: false, dryRun: false, rebuild: false, sign: false };
  for (let i = 0; i < argv.length; i++) {
    const a = argv[i];
    if (a === "--upload") out.upload = true;
    else if (a === "--dry-run") out.dryRun = true;
    else if (a === "--rebuild") out.rebuild = true;
    else if (a === "--sign") out.sign = true;
    else if (a === "--key" && argv[i + 1]) out.key = argv[++i];
    else if (!a.startsWith("-") && !out.tag) out.tag = a;
    else throw new Error(`unknown argument ${a} (a tag, --upload, --sign, --dry-run, --rebuild, --key FILE)`);
  }
  if (!out.tag && !out.dryRun) throw new Error("which release? Name its tag, or --dry-run");
  return out;
}

/** Why the files may not be uploaded: known before the build, so an hour is not spent on files that have nowhere to go. */
export async function uploadRefusals(hub: Hub, rules: Rules, tag: string, version: string, key: { publicKey?: string; path: string; unlocked?: boolean }, signers: string): Promise<string[]> {
  const out: string[] = [];
  const releases = await hub.releases(tag);
  if (releases.some((r) => !r.draft)) out.push(`${tag} is already released, and a published release is never changed: release a higher version`);
  if (releases.filter((r) => r.draft).length > 1) out.push(`there is more than one draft release of ${tag}: delete the wrong ones by hand`);
  if (rules.module) {
    const index = (await hub.releases(rules.module)).find((r) => !r.draft)?.assets.find((a) => a.name === "index.yaml");
    if (index) {
      const dir = mkdtempSync(join(process.env.TMPDIR ?? "/tmp", "relidx."));
      await hub.download(index, join(dir, "index.yaml"));
      const has = (Bun.YAML.parse(readFileSync(join(dir, "index.yaml"), "utf8")) as { releases?: Record<string, unknown> }).releases?.[version];
      rmSync(dir, { recursive: true, force: true });
      if (has) out.push(`${rules.module} ${version} is already in the published index: release a higher version`);
    }
  }
  if (!key.publicKey) out.push(`there is no release key at ${key.path} (${key.path}.pub was not found): make one as the release page says, "Once: the release key"`);
  else if (!hasSigner(signers) || !signers.includes(key.publicKey.split(" ")[1])) out.push(`${key.path}.pub is not in ${SIGNERS} on origin/main, so the release workflow would refuse its signature: add it there in a pull request first`);
  if (key.unlocked) out.push(`${key.path} has no passphrase, so any program on this Mac could sign a release as its owner: ssh-keygen -p -f ${key.path} (the public key stays the same)`);
  return out;
}

/** The files on the tag's draft release, which is made if there is none. The manifest and its signature go last. */
export async function upload(hub: Hub, rules: Rules, tag: string, version: string, dir: string): Promise<Release> {
  const all = await hub.releases(tag);
  if (all.some((r) => !r.draft)) throw new Error(`${tag} is already released: nothing was uploaded`);
  const notes = "Not released yet. This draft holds the macOS files the owner's Mac built; the release workflow checks them, adds the rest and publishes it.";
  const draft = all[0] ?? (await hub.createDraft(tag, `${tag} (not released yet)`, notes));
  for (const name of [...rules.files(version), MANIFEST, SIGNATURE]) {
    console.log(`uploading ${name}`);
    await put(hub, tag, draft, join(dir, name));
  }
  return draft;
}

/** The versions of what built it. */
function tools(b: Build): Record<string, string> {
  const line = (cmd: string[], pick = 0) => b.read(cmd).split("\n")[pick]?.trim() ?? "";
  return {
    macOS: `${line(["sw_vers", "-productVersion"])} (${line(["sw_vers", "-buildVersion"])})`,
    Xcode: b.read(["xcodebuild", "-version"]).replaceAll("\n", ", ").replace(/^Xcode /, ""),
    SDK: line(["xcrun", "--sdk", "macosx", "--show-sdk-version"]),
    rustc: line(["rustc", "--version"]).replace(/^rustc /, ""),
    cargo: line(["cargo", "--version"]).replace(/^cargo /, ""),
    clang: line(["xcrun", "clang", "--version"]),
    swift: line(["xcrun", "swiftc", "--version"]),
    bun: Bun.version,
  };
}

/** Paths of the person whose Mac this is, which must not be in a program others run. */
export function personalPaths(bytes: Uint8Array, home: string): boolean {
  return Buffer.from(bytes.buffer, bytes.byteOffset, bytes.byteLength).includes(`${home}/`);
}

async function build(tag: string, version: string, commit: string, dryRun: boolean, out: string, who?: Identity): Promise<MacBuild> {
  const parent = process.env;
  const work = realpathSync(mkdtempSync(join(parent.TMPDIR ?? "/tmp", "dzr.")));
  const beside = `${out}.work`;
  const clean = () => {
    for (const d of [work, beside]) rmSync(d, { recursive: true, force: true });
  };
  const stop = () => {
    clean();
    process.exit(130);
  };
  process.once("SIGINT", stop).once("SIGTERM", stop);
  try {
    for (const d of ["home", "cargo", "files"]) mkdirSync(join(work, d));
    const src = join(work, "src");
    for (const cmd of [
      ["git", "clone", "--quiet", "--shared", "--no-checkout", repo, src],
      ["git", "-C", src, "checkout", "--quiet", "--detach", commit],
    ]) if (Bun.spawnSync(cmd, { stdout: "inherit", stderr: "inherit" }).exitCode !== 0) throw new Error(`${cmd.join(" ")} failed`);
    const b = new Build(src, work, beside, join(work, "files"), version, commit, tag, buildEnv(parent, work, recipe.env), signer(asOwner, who));
    const installed = b.read(["rustup", "target", "list", "--installed"]).split("\n");
    for (const t of recipe.targets) if (!installed.includes(t)) throw new Error(`the Rust target ${t} is not installed: in ${repo}, run \`rustup target add ${t}\``);
    const used = tools(b);
    console.log(`${recipe.repository} ${version} at ${commit}${dryRun ? " (a dry run)" : ""}, in ${work}`);

    await recipe.build(b);

    await b.check("each program's oldest macOS is not newer than before, and it is signed", () => {
      const wrong = recipe.programs(b.out, version).flatMap((p) => unfit(p.name, p.bytes, p.newestMacos));
      if (wrong.length) throw new Error(wrong.join("\n"));
    });
    // On what is in the files, not on what was signed: packing may not have changed it.
    await b.check(`each program is signed ${who ? `by team ${who.team}, with a secure timestamp` : "ad hoc"}, with the hardened runtime, its own identifier and no entitlement but its own`, () => {
      const programs = recipe.programs(b.out, version);
      const paths = laidOut(programs, join(work, "signed"));
      const wrong = programs.flatMap((p, i) => faults(asOwner, p, paths[i], who?.team));
      if (wrong.length) throw new Error(wrong.join("\n"));
    });
    await b.check("no program holds a path of this Mac's owner", () => {
      const bad = recipe.programs(b.out, version).filter((p) => personalPaths(p.bytes, parent.HOME ?? "/Users/unknown"));
      if (bad.length) throw new Error(`${bad.map((p) => p.name).join(", ")} holds a path under ${parent.HOME}`);
    });
    // A build that changed its own source (Cargo.lock, say) did not build the commit.
    const changed = git(src, "status", "--porcelain");
    if (changed !== "") throw new Error(`the build changed the source it was built from:\n${changed}`);

    const m: MacBuild = {
      format: 1,
      repository: recipe.repository,
      tag,
      version,
      commit,
      dryRun,
      builtOn: BUILT_ON,
      builtAt: new Date().toISOString().replace(/\.\d+Z$/, "Z"),
      target: TARGET,
      tools: used,
      checks: b.checks,
      ...(who && { apple: { team: who.team } }),
      files: recipe.files(version).map((name) => entry(b.out, name)),
    };
    // Held to the rules the workflow will hold it to, apart from a dry run's being one.
    const wrong = mismatches({ ...m, dryRun: false }, expected(tag, version, commit));
    if (wrong.length) throw new Error(`the build is not what the release needs:\n- ${wrong.join("\n- ")}`);
    rmSync(out, { recursive: true, force: true });
    mkdirSync(out, { recursive: true });
    for (const f of m.files) writeFileSync(join(out, f.name), readFileSync(join(b.out, f.name)), { mode: 0o755 });
    return write(out, m);
  } finally {
    process.off("SIGINT", stop).off("SIGTERM", stop);
    clean();
  }
}

const expected = (tag: string, version: string, commit: string) => ({ repository: recipe.repository, tag, version, commit, files: recipe.files(version), checks: recipe.checks });

/** This tag's files from an earlier run, if they are whole and this commit's; a dry run's only for a dry run. */
export function kept(out: string, want: ReturnType<typeof expected>, dryRun = false): MacBuild | undefined {
  if (!existsSync(join(out, MANIFEST))) return undefined;
  const m = parse(readFileSync(join(out, MANIFEST), "utf8"));
  if (m.dryRun !== dryRun) return undefined;
  return mismatches({ ...m, dryRun: false }, want).length || differences(m, out).length ? undefined : m;
}

const say = (list: string[]) => {
  console.error(`release-mac: refused, and nothing was built or uploaded:\n${list.map((l) => `- ${l}`).join("\n")}`);
  process.exit(1);
};

async function main() {
  const a = args(process.argv.slice(2));
  const head = git(repo, "rev-parse", "HEAD") ?? "";
  const tree = a.dryRun ? recipe.tag(recipe.treeVersion(repo)) : undefined;
  const tag = a.tag ?? (tree as string);
  const version = recipe.version(tag);
  if (!version) return say([`${tag} is not a release tag of ${recipe.repository} (${recipe.tag("X.Y.Z")})`]);
  const ask = { tag, repository: recipe.repository, dryRun: a.dryRun, upload: a.upload };
  const no = refusals(gather(repo, ask), ask);
  if (no.length) return say(no);

  const hub = github(recipe.repository);
  const key = a.key ?? process.env.DOZE_RELEASE_KEY ?? join(process.env.HOME ?? "", ".ssh/doze-release");
  const signers = git(repo, "show", `refs/remotes/origin/main:${SIGNERS}`) ?? "";
  const why: string[] = [];
  if (a.upload) {
    const publicKey = existsSync(`${key}.pub`) ? readFileSync(`${key}.pub`, "utf8").trim() : undefined;
    why.push(...(await uploadRefusals(hub, recipe, tag, version, { publicKey, path: key, unlocked: unlocked(key) }, signers)));
  }
  const out = join(repo, "target/release-mac", `${tag.replaceAll("/", "-")}${a.dryRun ? "-dry-run" : ""}`);
  // A dry run builds each time, but for one whose files wait for Apple's answer.
  const earlier = a.rebuild || (a.dryRun && !a.sign) ? undefined : kept(out, expected(tag, version, head), a.dryRun);
  const profile = process.env.DOZE_RELEASE_NOTARY_PROFILE;
  const apple = signing(asOwner, a, recipe.team, earlier, { identity: process.env.DOZE_RELEASE_IDENTITY, profile });
  why.push(...apple.why);
  if (why.length) return say(why);

  // Lower than what else runs here; a shell already lower stays so (raising it back is refused).
  if (getPriority() < constants.priority.PRIORITY_BELOW_NORMAL) setPriority(constants.priority.PRIORITY_BELOW_NORMAL);
  // Someone is to sign: the files from before are not that team's.
  const before = apple.who ? undefined : earlier;
  if (earlier && !before) console.log(`${out} has this tag's files, signed ${earlier.apple ? `by team ${earlier.apple.team}` : "ad hoc"}: they are built again, to be signed by team ${apple.who?.team}`);
  if (a.upload && !apple.who && !before?.apple) console.log("recipe.ts names no Apple team, so what is uploaded is signed ad hoc and not notarised, also where --sign made signed files before. To upload signed ones: --sign --upload");
  if (before) console.log(`${out} has this tag's files, built ${before.builtAt} (--rebuild builds them again)`);
  let m = before ?? (await build(tag, version, head, a.dryRun, out, apple.who));
  if (m.apple && (a.sign || a.upload)) m = notarise(asOwner, out, m, () => recipe.programs(out, version), profile ?? "");
  console.log(`\n${out}`);
  for (const f of m.files) console.log(`  ${f.sha256}  ${f.bytes}  ${f.name}`);
  console.log(`  ${MANIFEST}: ${m.checks.length} checks passed`);
  console.log(m.apple ? `  signed by team ${m.apple.team}${m.apple.accepted ? ", and notarised" : "; not notarised yet"}` : "  signed ad hoc: no Developer ID, not notarised (--sign does both)");

  if (!a.upload) {
    console.log(a.dryRun ? "\nA dry run: these files cannot be released." : `\nNothing was uploaded. To put them on ${tag}'s draft release: just release-mac ${tag} --upload`);
    return;
  }
  if (m.apple) {
    const wrong = doubts(asOwner, recipe.programs(out, version), m.apple.team);
    if (wrong.length) throw new Error(`the programs in ${out} cannot be confirmed, so nothing was uploaded:\n- ${wrong.join("\n- ")}\nIf only Apple's word is missing, see that this Mac is online and give the same command again in a few minutes: nothing is built again. If that does not help, they are not the programs Apple accepted: add --sign --rebuild`);
  }
  sign(join(out, MANIFEST), key);
  const unsigned = refused(readFileSync(join(out, MANIFEST)), readFileSync(join(out, SIGNATURE), "utf8"), signers);
  if (unsigned) throw new Error(`the signature just made does not verify: ${unsigned}. Nothing was uploaded.`);
  const draft = await upload(hub, recipe, tag, version, out);
  const run = (await hub.runs(recipe.workflow, tag))[0];
  console.log(`\nOn the draft release of ${tag}: ${draft.html_url}\nIt is not public. The release workflow checks these files and publishes.`);
  if (!run) console.log(`No run of ${recipe.workflow} for ${tag} was found: it starts when the tag is pushed.`);
  else console.log(`When the run's other jobs are done (${run.html_url}):\n  gh run rerun ${run.id} --failed -R ${recipe.repository}`);
}

if (import.meta.main)
  await main().catch((e) => {
    console.error(`release-mac: ${(e as Error).message}`);
    process.exit(1);
  });
