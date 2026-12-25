// The few things a release needs from GitHub, through `gh`. An interface, so the tests can stand in for it.
import { writeFileSync } from "node:fs";
import { basename } from "node:path";

export type Asset = { id: number; name: string; size: number; digest: string | null };
export type Release = { id: number; tag_name: string; draft: boolean; html_url: string; assets: Asset[] };
export type Run = { id: number; head_sha: string; status: string; conclusion: string | null; html_url: string };

export interface Hub {
  /** Every release of the tag, drafts included. GitHub shows a draft only to a token that may write. */
  releases(tag: string): Promise<Release[]>;
  /** The commit the tag names on GitHub, through an annotated tag; nothing when there is no such tag. */
  tagCommit(tag: string): Promise<string | undefined>;
  download(asset: Asset, to: string): Promise<void>;
  createDraft(tag: string, title: string, notes: string): Promise<Release>;
  upload(release: Release, path: string): Promise<void>;
  deleteAsset(asset: Asset): Promise<void>;
  publish(release: Release, how: { title: string; notes: string; latest: boolean }): Promise<void>;
  deleteDraft(release: Release): Promise<void>;
  runs(workflow: string, tag: string): Promise<Run[]>;
}

async function gh(args: string[], stdin?: string): Promise<Buffer> {
  const p = Bun.spawn(["gh", ...args], { stdin: stdin === undefined ? "ignore" : Buffer.from(stdin), stdout: "pipe", stderr: "pipe" });
  const [out, err, code] = await Promise.all([new Response(p.stdout).arrayBuffer(), new Response(p.stderr).text(), p.exited]);
  if (code !== 0) throw new Error(`gh ${args.slice(0, 4).join(" ")}: ${err.trim()}`);
  return Buffer.from(out);
}

export function github(repository: string): Hub {
  const api = `repos/${repository}`;
  const json = async (args: string[], body?: unknown) => JSON.parse((await gh(["api", ...args, ...(body === undefined ? [] : ["--input", "-"])], body === undefined ? undefined : JSON.stringify(body))).toString() || "null");
  return {
    async releases(tag) {
      // By listing: `releases/tags/<tag>` never answers with a draft.
      const pages = (await json([`${api}/releases?per_page=100`, "--paginate", "--slurp"])) as Release[][];
      return pages.flat().filter((r) => r.tag_name === tag);
    },
    async tagCommit(tag) {
      const refs = (await json([`${api}/git/matching-refs/tags/${tag}`])) as { ref: string; object: { type: string; sha: string } }[];
      let object = refs.find((r) => r.ref === `refs/tags/${tag}`)?.object;
      while (object?.type === "tag") object = ((await json([`${api}/git/tags/${object.sha}`])) as { object: { type: string; sha: string } }).object;
      return object?.sha;
    },
    async download(asset, to) {
      writeFileSync(to, await gh(["api", "-H", "Accept: application/octet-stream", `${api}/releases/assets/${asset.id}`]));
    },
    createDraft: (tag, title, notes) => json([`${api}/releases`], { tag_name: tag, name: title, body: notes, draft: true }) as Promise<Release>,
    async upload(release, path) {
      const url = `https://uploads.github.com/${api}/releases/${release.id}/assets?name=${encodeURIComponent(basename(path))}`;
      await gh(["api", "--method", "POST", "-H", "Content-Type: application/octet-stream", url, "--input", path]);
    },
    async deleteAsset(asset) {
      await gh(["api", "--method", "DELETE", `${api}/releases/assets/${asset.id}`]);
    },
    async publish(release, { title, notes, latest }) {
      await json(["--method", "PATCH", `${api}/releases/${release.id}`], { name: title, body: notes, draft: false, make_latest: latest ? "true" : "false" });
    },
    async deleteDraft(release) {
      await gh(["api", "--method", "DELETE", `${api}/releases/${release.id}`]);
    },
    async runs(workflow, tag) {
      const r = (await json([`${api}/actions/workflows/${workflow}/runs?event=push&branch=${encodeURIComponent(tag)}&per_page=20`])) as { workflow_runs: Run[] };
      return r.workflow_runs;
    },
  };
}

/** Uploads a file, over one of that name. An upload that failed half way leaves a broken asset, which blocks the next try,
 * so the old one is removed first. A draft made a moment ago may not be in GitHub's list yet: it is looked for again for
 * half a minute before it is said to be gone. The release is read again each time: once published, it is left alone (`rolling` is a
 * module's release, which is published and grows). */
export async function put(hub: Hub, tag: string, release: Release, path: string, how: { rolling?: boolean; wait?: (ms: number) => Promise<void> } = {}) {
  const wait = how.wait ?? Bun.sleep;
  const listed = async () => (await hub.releases(tag)).find((r) => r.id === release.id);
  for (let attempt = 1; ; attempt++) {
    let now = await listed();
    for (let look = 0; !now && look < 10; look++) {
      await wait(3_000);
      now = await listed();
    }
    if (!now) throw new Error(`the release of ${tag} is gone`);
    if (!now.draft && !how.rolling) throw new Error(`the release ${tag} is published: nothing in it is changed`);
    const old = now.assets.find((a) => a.name === basename(path));
    try {
      if (old) await hub.deleteAsset(old);
      return await hub.upload(release, path);
    } catch (e) {
      if (attempt === 3) throw e;
      console.log(`the upload of ${basename(path)} failed (attempt ${attempt}), again in 15 s: ${(e as Error).message}`);
      await wait(15_000);
    }
  }
}
