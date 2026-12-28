// For the tests: a GitHub in memory, Apple's commands without Apple, release keys made on the spot, and a program's header.
import { appendFileSync, mkdtempSync, readdirSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { basename, join } from "node:path";
import type { Answer, Run as Command } from "./apple";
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

export const TEAM = "ABCDE12345";
export const SHA1 = "A1".repeat(20);
const SIGNED = "\nSIGNED";

/** codesign, security, ditto and notarytool as a Mac with a certificate has them. A signature is a line at the end of the
 * file, so it goes where the bytes go; what is printed is worded as the real ones word it. */
export class FakeApple {
  log: string[][] = [];
  /** What `security find-identity` lists. */
  certificates = [{ sha1: SHA1, title: `Developer ID Application: A Person (${TEAM})` }];
  profiles = ["notary"];
  /** What becomes of a submission, and whether Apple has got that far. */
  verdict = "Accepted";
  answered = true;
  /** Changes a signature as it is made: a flag codesign was not given, a clock that was not Apple's. */
  spoil: (s: Record<string, unknown>) => void = () => {};
  /** What the next signatures fail with, one each. */
  stumbles: string[] = [];
  /** How often Apple does not know a program yet, when asked whether it is notarised. */
  unknown = 0;
  /** The programs of each submission. */
  sent: string[][] = [];

  /** The commands of one tool, without its name. */
  asked = (tool: string) => this.log.filter((c) => c.includes(tool)).map((c) => c.slice(c.indexOf(tool) + 1));

  run: Command = (cmd) => {
    this.log.push(cmd);
    const [tool, ...a] = cmd[0] === "xcrun" ? cmd.slice(1) : cmd;
    const after = (flag: string) => (a.includes(flag) ? a[a.indexOf(flag) + 1] : undefined);
    const ok = (out = "", err = ""): Answer => ({ code: 0, out, err });
    const no = (err: string): Answer => ({ code: 1, out: "", err });
    if (tool === "security") return ok(`${this.certificates.map((c, i) => `  ${i + 1}) ${c.sha1} "${c.title}"\n`).join("")}     ${this.certificates.length} valid identities found\n`);
    if (tool === "ditto") {
      writeFileSync(a[3], readdirSync(a[2]).sort().join("\n"));
      return ok();
    }
    if (tool === "codesign") return this.codesign(a, after, ok, no);
    if (tool !== "notarytool") throw new Error(`the tests have no ${tool}`);
    if (!this.profiles.includes(after("--keychain-profile") ?? "")) return no(`Error: No Keychain password item found for profile: ${after("--keychain-profile")}`);
    const id = "00000000-0000-4000-8000-00000000000";
    if (a[0] === "history") return ok('{"history": []}');
    if (a[0] === "submit") return ok(JSON.stringify({ id: `${id}${this.sent.push(readFileSync(a[1], "utf8").split("\n"))}`, message: "Successfully uploaded file" }));
    if (!a[1]?.startsWith(id)) return no("Submission does not exist or does not belong to your team.");
    if (a[0] === "log") return ok('{"status": "Invalid", "issues": [{"message": "The signature does not include a secure timestamp."}]}');
    return ok(a[0] === "info" ? JSON.stringify({ id: a[1], status: this.answered ? this.verdict : "In Progress" }) : "");
  };

  private codesign(a: string[], after: (flag: string) => string | undefined, ok: (out?: string, err?: string) => Answer, no: (err: string) => Answer): Answer {
    const path = a.at(-1) as string;
    const text = readFileSync(path, "latin1");
    if (a.includes("--sign")) {
      const who = after("--sign");
      const cert = this.certificates.find((c) => c.sha1 === who);
      const stumble = this.stumbles.shift();
      if (stumble) return no(stumble);
      if (who !== "-" && !cert) return no(`${who}: no identity found`);
      const s = { title: cert?.title, runtime: after("--options") === "runtime", identifier: after("--identifier"), entitlements: a.includes("--entitlements") ? readFileSync(after("--entitlements") as string, "utf8") : "", timestamp: a.includes("--timestamp") };
      this.spoil(s);
      writeFileSync(path, text.split(SIGNED)[0], "latin1");
      appendFileSync(path, `${SIGNED}${JSON.stringify(s)}`);
      return ok("", `${path}: replacing existing signature`);
    }
    if (!text.includes(SIGNED)) return no(`${path}: code object is not signed at all`);
    const s = JSON.parse(text.split(SIGNED)[1]);
    if (a.includes("--check-notarization") && (!s.title || this.unknown-- > 0)) return no("test-requirement: code failed to satisfy specified code requirement(s)");
    if (a.includes("--verify")) return ok();
    if (a.includes("--entitlements")) return ok(s.entitlements);
    const flags = [...(s.title ? [] : ["adhoc"]), ...(s.runtime ? ["runtime"] : [])];
    return ok("", [
      `Executable=${path}`,
      `Identifier=${s.identifier}`,
      `CodeDirectory v=20500 size=512 flags=0x10000(${flags.join(",") || "none"}) hashes=5+7 location=embedded`,
      ...(s.title ? [`Authority=${s.title}`, "Authority=Developer ID Certification Authority", "Authority=Apple Root CA", `${s.timestamp ? "Timestamp" : "Signed Time"}=28 Dec 2026 at 21:00:00`] : ["Signature=adhoc"]),
      `TeamIdentifier=${/\((\w+)\)$/.exec(s.title ?? "")?.[1] ?? "not set"}`,
    ].join("\n"));
  }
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
