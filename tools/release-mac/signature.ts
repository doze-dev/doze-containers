// The signature on mac-build.json, by `ssh-keygen -Y` (on every Mac and runner). It is what makes the manifest worth
// checking: whoever may edit a draft release could replace the files and the manifest together, but not sign for them.
// The private key is on the owner's Mac only; the public one is in `allowed-signers`, read from origin/main, which
// changes only through a reviewed pull request, so a tag cannot bring a key of its own.
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

export const SIGNERS = "tools/release-mac/allowed-signers";
/** Who the key signs as, and for what: a signature made for anything else does not verify. */
export const SIGNER = "owner-mac";
export const NAMESPACE = "doze-release-mac";

/** Whether any key is listed at all: an empty list is a set-up step not done, not a bad signature. */
export const hasSigner = (signers: string) => signers.split("\n").some((l) => l.trim() !== "" && !l.trim().startsWith("#"));

/** Whether anyone at this Mac could sign with the key: it opens with an empty passphrase. */
export const unlocked = (key: string) => Bun.spawnSync(["ssh-keygen", "-y", "-P", "", "-f", key], { stdin: "ignore", stdout: "ignore", stderr: "ignore" }).exitCode === 0;

/** Signs `file`, leaving `<file>.sig`. ssh-keygen asks for the key's passphrase on the terminal. */
export function sign(file: string, key: string) {
  rmSync(`${file}.sig`, { force: true });
  const r = Bun.spawnSync(["ssh-keygen", "-Y", "sign", "-f", key, "-n", NAMESPACE, file], { stdin: "inherit", stdout: "inherit", stderr: "inherit" });
  if (r.exitCode !== 0) throw new Error(`ssh-keygen could not sign ${file} with ${key}`);
}

/** Why the signature is not one of `signers`' over these bytes; nothing when it is. */
export function refused(bytes: Uint8Array | string, signature: string, signers: string): string | undefined {
  if (!hasSigner(signers)) return `${SIGNERS} on main lists no key (docs: "Once: the release key")`;
  const dir = mkdtempSync(join(tmpdir(), "relsig."));
  try {
    writeFileSync(join(dir, "signers"), signers);
    writeFileSync(join(dir, "sig"), signature);
    const r = Bun.spawnSync(["ssh-keygen", "-Y", "verify", "-f", join(dir, "signers"), "-I", SIGNER, "-n", NAMESPACE, "-s", join(dir, "sig")], { stdin: Buffer.from(bytes), stdout: "pipe", stderr: "pipe" });
    return r.exitCode === 0 ? undefined : `the signature is not by a key ${SIGNERS} on main lists (${(r.stderr.toString() || r.stdout.toString()).trim().split("\n")[0]})`;
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}
