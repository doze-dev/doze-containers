// For the tests: a GitHub in memory, release keys made on the spot, and a program's header.
import { mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { basename, join } from "node:path";
import type { Asset, Hub, Release, Run } from "./github";
import { sha256 } from "./manifest";

export const COMMIT = "1111111111111111111111111111111111111111";
export const temp = (name = "relmac.") => mkdtempSync(join(tmpdir(), name));

export class FakeHub implements Hub {
  all: Release[] = [];
  tags = new Map<string, string>();
  bytes = new Map<number, Buffer>();
  allRuns: Run[] = [];
  /** What was changed, in order. */
  log: string[] = [];
  /** Uploads of a name that fail, by how many times; each leaves a broken asset, as GitHub does. */
  failing = new Map<string, number>();
  /** How many times a new draft is left out of the list, as GitHub does for a moment. */
  slow = 0;
  private next = 1;

  add(tag: string, draft: boolean, files: Record<string, string | Buffer> = {}): Release {
    const r: Release = { id: this.next++, tag_name: tag, draft, html_url: `https://github.example/${tag}`, assets: [] };
    this.all.push(r);
    for (const [name, content] of Object.entries(files)) this.asset(r, name, Buffer.from(content));
    return r;
  }
  asset(r: Release, name: string, content: Buffer) {
    const a: Asset = { id: this.next++, name, size: content.length, digest: `sha256:${sha256(content)}` };
    r.assets.push(a);
    this.bytes.set(a.id, content);
  }
  names = (tag: string) => this.all.filter((r) => r.tag_name === tag).flatMap((r) => r.assets.map((a) => a.name)).sort();

  releases = async (tag: string) => {
    if (this.all.some((r) => r.tag_name === tag) && this.slow-- > 0) return [];
    return structuredClone(this.all.filter((r) => r.tag_name === tag));
  };
  tagCommit = async (tag: string) => this.tags.get(tag);
  download = async (a: Asset, to: string) => writeFileSync(to, this.bytes.get(a.id)!);
  createDraft = async (tag: string) => {
    this.log.push(`draft ${tag}`);
    return structuredClone(this.add(tag, true));
  };
  upload = async (r: Release, path: string) => {
    const real = this.all.find((x) => x.id === r.id)!;
    const left = this.failing.get(basename(path)) ?? 0;
    if (real.assets.some((a) => a.name === basename(path))) throw new Error("already_exists");
    if (left > 0) {
      this.failing.set(basename(path), left - 1);
      this.asset(real, basename(path), Buffer.from("half"));
      throw new Error("the connection was lost");
    }
    this.log.push(`upload ${basename(path)}`);
    this.asset(real, basename(path), readFileSync(path));
  };
  deleteAsset = async (a: Asset) => {
    this.log.push(`delete ${a.name}`);
    for (const r of this.all) r.assets = r.assets.filter((x) => x.id !== a.id);
  };
  publish = async (r: Release) => {
    this.log.push(`publish ${r.tag_name}`);
    this.all.find((x) => x.id === r.id)!.draft = false;
  };
  deleteDraft = async (r: Release) => {
    this.log.push(`delete draft ${r.tag_name}`);
    this.all = this.all.filter((x) => x.id !== r.id);
  };
  runs = async () => this.allRuns;
}

/** A key pair with no passphrase, and its line in allowed-signers. */
export function key(name = "key"): { path: string; publicKey: string; signers: string } {
  const path = join(temp(), name);
  const r = Bun.spawnSync(["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-C", "a test", "-f", path]);
  if (r.exitCode !== 0) throw new Error("ssh-keygen failed");
  const publicKey = readFileSync(`${path}.pub`, "utf8").trim();
  return { path, publicKey, signers: `# a comment\nowner-mac namespaces="doze-release-mac" ${publicKey}\n` };
}

/** The header of an arm64 macOS program: its oldest macOS and, unless told not to, a signature's load command. */
export function machO(minos: [number, number], signed = true, cpu = 0x0100000c): Buffer {
  const b = Buffer.alloc(32 + 24 + 16);
  b.writeUInt32LE(0xfeedfacf, 0);
  b.writeUInt32LE(cpu, 4);
  b.writeUInt32LE(signed ? 2 : 1, 16);
  b.writeUInt32LE(0x32, 32);
  b.writeUInt32LE(24, 36);
  b.writeUInt32LE((minos[0] << 16) | (minos[1] << 8), 44);
  b.writeUInt32LE((27 << 16) | (3 << 8), 48);
  b.writeUInt32LE(0x1d, 56);
  b.writeUInt32LE(16, 60);
  return b;
}
