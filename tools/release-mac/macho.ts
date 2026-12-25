// The two facts about a macOS program that its bytes tell on any machine: the oldest macOS it runs on, and that it
// carries a code signature (arm64 macOS runs no program without one). Whether the signature is valid only `codesign`
// can say; release-mac.ts asks it on the Mac.
const MAGIC_64 = 0xfeedfacf;
const CPU_ARM64 = 0x0100000c;
const LC_CODE_SIGNATURE = 0x1d;
const LC_BUILD_VERSION = 0x32;

export type Program = { minos: string; sdk: string; signed: boolean };

const version = (v: number) => `${v >>> 16}.${(v >>> 8) & 0xff}`;

export function program(bytes: Uint8Array): Program {
  const d = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  if (bytes.length < 32 || d.getUint32(0, true) !== MAGIC_64) throw new Error("not a 64-bit Mach-O program");
  if (d.getUint32(4, true) !== CPU_ARM64) throw new Error("not an arm64 program");
  const commands = d.getUint32(16, true);
  const out: Program = { minos: "", sdk: "", signed: false };
  for (let i = 0, at = 32; i < commands; i++) {
    if (at + 8 > bytes.length) throw new Error("its load commands run past its end");
    const [cmd, size] = [d.getUint32(at, true), d.getUint32(at + 4, true)];
    if (size < 8 || at + size > bytes.length) throw new Error("its load commands run past its end");
    if (cmd === LC_CODE_SIGNATURE) out.signed = true;
    if (cmd === LC_BUILD_VERSION && size >= 20) {
      out.minos = version(d.getUint32(at + 12, true));
      out.sdk = version(d.getUint32(at + 16, true));
    }
    at += size;
  }
  return out;
}

/** Why a program may not be released: it asks for a newer macOS than `newest`, or has no signature. */
export function unfit(name: string, bytes: Uint8Array, newest: string): string[] {
  let p: Program;
  try {
    p = program(bytes);
  } catch (e) {
    return [`${name}: ${(e as Error).message}`];
  }
  const number = (v: string) => v.split(".").reduce((n, part) => n * 1000 + Number(part), 0);
  const out: string[] = [];
  if (!p.minos) out.push(`${name} does not say which macOS it needs`);
  else if (number(p.minos) > number(newest)) out.push(`${name} needs macOS ${p.minos}; a release's may need ${newest} at most`);
  if (!p.signed) out.push(`${name} has no code signature`);
  return out;
}
