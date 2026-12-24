// The one place a release becomes public, run by the release workflow after every check:
//
//   bun tools/release-mac/publish.ts release --tag T --dir DIR --title "..." --notes FILE [--latest false]
//   bun tools/release-mac/publish.ts rolling --tag T --module aws --version V --dir DIR [--drop-draft true]
//
// `release` turns the tag's draft into the release: it takes out whatever DIR does not have, uploads DIR, reads the
// draft back, and publishes only if its files are DIR's, by name, size and sha256. Until that last step the release is a
// draft nobody else sees, so one that stops half way never looks finished.
//
// `rolling` adds a module's version to the module's one release (tag = its name), which doze-registry signs from. The
// archives go first and index.yaml last: the registry reads the index, so it never finds a version whose files are not
// there. A version already in the published index is refused, and the archives that index names are never touched.
import { existsSync, readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { annotate, flag } from "./check";
import { type Asset, github, type Hub, put, type Release } from "./github";
import { type Entry, entry } from "./manifest";
import { recipe } from "./recipe";

const files = (dir: string) => readdirSync(dir).sort().map((name) => entry(dir, name));
const same = (a: Asset, f: Entry) => a.size === f.bytes && a.digest === `sha256:${f.sha256}`;

/** How the release's files differ from `want`; empty when they are the same. */
export function assetDifferences(assets: Asset[], want: Entry[]): string[] {
  const out = assets.filter((a) => !want.some((f) => f.name === a.name)).map((a) => `${a.name} is on the release and is not one of its files`);
  for (const f of want) {
    const a = assets.find((x) => x.name === f.name);
    if (!a) out.push(`${f.name} is not on the release`);
    else if (!same(a, f)) out.push(`${f.name} on the release is ${a.size} bytes, ${a.digest}; it was built as ${f.bytes} bytes, sha256:${f.sha256}`);
  }
  return out;
}

export type How = { tag: string; commit: string; title: string; notes: string; latest: boolean };

export async function release(hub: Hub, dir: string, how: How): Promise<string> {
  const want = files(dir);
  if (!want.length) throw new Error(`${dir} has no files`);
  const all = await hub.releases(how.tag);
  const published = all.find((r) => !r.draft);
  if (published) {
    const differ = assetDifferences(published.assets, want);
    if (!differ.length) return `${how.tag} is already published with these files: ${published.html_url}`;
    throw new Error(`${how.tag} is already published, and a published release is never changed:\n- ${differ.join("\n- ")}`);
  }
  if (all.length > 1) throw new Error(`there are ${all.length} draft releases of ${how.tag}: delete the wrong ones by hand`);
  const draft: Release = all[0] ?? (await hub.createDraft(how.tag, how.title, how.notes));
  for (const a of draft.assets) if (!want.some((f) => f.name === a.name)) await hub.deleteAsset(a);
  for (const f of want) if (!draft.assets.some((a) => a.name === f.name && same(a, f))) await put(hub, how.tag, draft, join(dir, f.name));

  const now = (await hub.releases(how.tag)).find((r) => r.id === draft.id);
  const differ = now ? assetDifferences(now.assets, want) : ["the draft is gone"];
  if (differ.length) throw new Error(`the draft of ${how.tag} is not what was built; it stays a draft:\n- ${differ.join("\n- ")}`);
  const named = await hub.tagCommit(how.tag);
  if (named !== how.commit) throw new Error(`the tag ${how.tag} now names ${named ?? "nothing"}, not ${how.commit}: the draft stays a draft`);
  await hub.publish(draft, how);
  return `${how.tag} is published`;
}

type Index = { module?: string; releases?: Record<string, { artifacts?: Record<string, { sha256?: string }> }> };

/** Why this version may not join the published index; nothing when it may. */
export function indexRefusal(published: string | undefined, next: string, version: string): string | undefined {
  const [old, now] = [published === undefined ? {} : (Bun.YAML.parse(published) as Index), Bun.YAML.parse(next) as Index];
  if (!now.releases?.[version]) return `the new index.yaml has no version ${version}`;
  if (old.releases?.[version]) return `${version} is already in the published index: a published version is never changed. Release a higher version.`;
  for (const [v, r] of Object.entries(old.releases ?? {}))
    for (const [target, art] of Object.entries(r.artifacts ?? {}))
      if (now.releases[v]?.artifacts?.[target]?.sha256 !== art.sha256) return `the new index.yaml drops or changes ${v} for ${target}, which is published (was another release made meanwhile? run the package job again)`;
  return undefined;
}

export async function rolling(hub: Hub, dir: string, how: { tag: string; commit: string; module: string; version: string; dropDraft: boolean; notes: string }, read: (a: Asset) => Promise<string>): Promise<string> {
  const want = files(dir);
  const all = await hub.releases(how.module);
  let target = all.find((r) => !r.draft);
  const index = target?.assets.find((a) => a.name === "index.yaml");
  const mine = want.find((f) => f.name === "index.yaml");
  if (!mine) throw new Error(`${dir} has no index.yaml`);
  // A run again after everything arrived: the index is the last file, so its being there means the rest is.
  if (!index || !same(index, mine)) {
    const why = indexRefusal(index && (await read(index)), readFileSync(join(dir, "index.yaml"), "utf8"), how.version);
    if (why) throw new Error(why);
    if ((await hub.tagCommit(how.tag)) !== how.commit) throw new Error(`the tag ${how.tag} no longer names ${how.commit}`);
    if (!target) {
      target = await hub.createDraft(how.module, `${how.module} module`, how.notes);
      await hub.publish(target, { title: `${how.module} module`, notes: how.notes, latest: true });
    }
    const moving = ["meta.yaml", "index.yaml"];
    for (const f of want.filter((f) => !moving.includes(f.name))) {
      const there = target.assets.find((a) => a.name === f.name);
      if (there && same(there, f)) continue;
      // Not in the index, so no doze.lock names it: what a run that stopped half way left. Its bytes are not this build's.
      if (there) console.log(`${f.name}: replacing what an unfinished run left (it is in no index)`);
      await put(hub, how.module, target, join(dir, f.name), { rolling: true });
    }
    for (const name of moving) if (existsSync(join(dir, name))) await put(hub, how.module, target, join(dir, name), { rolling: true });
  }
  // The Mac's draft has done its work; its files are in the archives, and its manifest beside them.
  if (how.dropDraft) for (const d of (await hub.releases(how.tag)).filter((r) => r.draft)) await hub.deleteDraft(d);
  return `${how.module} ${how.version} is on the '${how.module}' release`;
}

if (import.meta.main) {
  try {
    const hub = github(recipe.repository);
    const commit = process.env.GITHUB_SHA ?? "";
    const optional = (name: string, otherwise: string) => (process.argv.includes(`--${name}`) ? flag(name) : otherwise);
    const said =
      process.argv[2] === "release"
        ? await release(hub, flag("dir"), { tag: flag("tag"), commit, title: flag("title"), notes: readFileSync(flag("notes"), "utf8"), latest: optional("latest", "true") === "true" })
        : process.argv[2] === "rolling"
          ? await rolling(
              hub,
              flag("dir"),
              {
                tag: flag("tag"),
                commit,
                module: flag("module"),
                version: flag("version"),
                dropDraft: optional("drop-draft", "false") === "true",
                notes: `The doze ${flag("module")} module (protocol 2): index.yaml, meta.yaml and an archive per target. doze-registry signs from here.`,
              },
              async (a) => {
                const to = join(process.env.RUNNER_TEMP ?? "/tmp", `published-${a.id}`);
                await hub.download(a, to);
                return readFileSync(to, "utf8");
              },
            )
          : (() => {
              throw new Error("publish.ts release|rolling (see the head of this file)");
            })();
    console.log(process.env.GITHUB_ACTIONS ? `::notice::${said}` : said);
  } catch (e) {
    annotate((e as Error).message);
    process.exit(1);
  }
}
