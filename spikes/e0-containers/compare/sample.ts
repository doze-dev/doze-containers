// sample.ts --out FILE --label NAME --secs N [--every S] ENGINE...
//
// Samples every process that belongs to each ENGINE, by exact PID, every S seconds (default 10) for N seconds, and
// appends one JSON line per engine per tick to FILE. An engine is named by what its processes carry:
//   colima:PROFILE   `limactl hostagent` and the ssh port-forward of ~/.colima/_lima/colima-PROFILE, any process
//                    whose arguments name that folder, and the Virtualization.framework process holding its disk;
//                    Lima's `usernet` (one for every Colima profile on this Mac) is recorded apart, as `shared`
//   doze:DIR         every program run from DIR (the engine's set is copied there: the daemon, `doze-vmm`), and the
//                    Virtualization.framework process holding a file under DIR
// A VM's memory and vCPUs live in macOS's `com.apple.Virtualization.VirtualMachine` XPC process, a child of launchd,
// not of the engine; it is matched to its engine by the files it holds open (lsof), once per PID.
// Each tick also runs `top -l 2 -s S-1` over the same PIDs for its POWER column (the second sample, a rate).
import { rusage, type Usage } from "./rusage";

const args = process.argv.slice(2);
const opt = (name: string, dflt?: string) => {
  const i = args.indexOf(name);
  if (i < 0) return dflt;
  const v = args[i + 1];
  args.splice(i, 2);
  return v;
};
const out = opt("--out");
const label = opt("--label", "window");
const secs = Number(opt("--secs", "60"));
const every = Number(opt("--every", "10"));
const engines = args;
if (!out || engines.length === 0) {
  console.error("usage: sample.ts --out FILE --label NAME --secs N [--every S] colima:PROFILE|doze:DIR ...");
  process.exit(2);
}

const sh = (cmd: string[]) => {
  const r = Bun.spawnSync(cmd, { stdout: "pipe", stderr: "ignore" });
  return r.stdout.toString();
};
const pgrep = (pattern: string) =>
  sh(["pgrep", "-f", pattern])
    .split("\n")
    .filter(Boolean)
    .map(Number)
    .filter((p) => p !== process.pid);
const command = (pid: number) => sh(["ps", "-o", "command=", "-p", String(pid)]).trim();

const vmOwner = new Map<number, string>();
function vmFiles(pid: number): string {
  let files = vmOwner.get(pid);
  if (files === undefined) {
    files = sh(["lsof", "-Fn", "-p", String(pid)]);
    vmOwner.set(pid, files);
  }
  return files;
}

type Proc = { pid: number; role: string };
function processes(engine: string): { own: Proc[]; shared: Proc[] } {
  const [kind, name] = engine.split(/:(.*)/s) as [string, string];
  const mark = kind === "colima" ? `/_lima/colima-${name}/` : name.endsWith("/") ? name : `${name}/`;
  const own: Proc[] = [];
  const shared: Proc[] = [];
  for (const pid of pgrep(mark.replace(/\/$/, ""))) {
    const c = command(pid);
    // Only the engine's own programs: a shell or a tool whose arguments happen to name the folder is not.
    const argv0 = c.split(" ")[0] ?? "";
    const exe = argv0.split("/").pop() ?? "";
    const ours = kind === "colima"
      ? ["limactl", "ssh:", "ssh", "colima"].includes(exe) || argv0.startsWith("ssh:")
      : argv0.startsWith(mark) || argv0.startsWith(`/private${mark}`);
    if (!ours) continue;
    const role = /hostagent/.test(c)
      ? "hostagent"
      : /^ssh/.test(c)
        ? "ssh"
        : /doze-vmm/.test(c)
          ? "doze-vmm"
          : /doze-containersd/.test(c)
            ? "doze-containersd"
            : /colima/.test(c)
              ? "colima"
              : c.split(" ")[0]!.split("/").pop()!;
    own.push({ pid, role });
  }
  if (kind === "colima") {
    for (const pid of pgrep(`colima daemon start ${name}`)) own.push({ pid, role: "colima-daemon" });
    for (const pid of pgrep("limactl usernet")) shared.push({ pid, role: "usernet" });
  }
  for (const pid of pgrep("com.apple.Virtualization.VirtualMachine")) {
    const files = vmFiles(pid);
    if (kind === "colima" ? files.includes(`/_lima/colima-${name}/`) || files.includes(`/_disks/colima-${name}/`)
      : files.includes(mark) || files.includes(`/private${mark}`)) own.push({ pid, role: "vm" });
  }
  const seen = new Set<number>();
  return { own: own.filter((p) => !seen.has(p.pid) && seen.add(p.pid)), shared };
}

async function topPower(pids: number[], s: number): Promise<Record<number, { power: number; idlew: number }>> {
  if (pids.length === 0) return {};
  const cmd = ["top", "-l", "2", "-s", String(Math.max(1, s)), "-stats", "pid,power,idlew"];
  for (const p of pids) cmd.push("-pid", String(p));
  const p = Bun.spawn(cmd, { stdout: "pipe", stderr: "ignore" });
  const text = await new Response(p.stdout).text();
  const blocks = text.split(/^PID\s+POWER.*$/m);
  const last = blocks[blocks.length - 1] ?? "";
  const res: Record<number, { power: number; idlew: number }> = {};
  for (const line of last.split("\n")) {
    const m = line.trim().match(/^(\d+)\s+([\d.]+)\s+(\d+)/);
    if (m) res[Number(m[1])] = { power: Number(m[2]), idlew: Number(m[3]) };
  }
  return res;
}

const file = Bun.file(out);
const writer = file.writer();
const ticks = Math.max(1, Math.round(secs / every));
for (let i = 0; i <= ticks; i++) {
  const started = Date.now();
  const sets = engines.map((e) => ({ engine: e, ...processes(e) }));
  const all = sets.flatMap((s) => [...s.own, ...s.shared].map((p) => p.pid));
  const powerP = i < ticks ? topPower(all, every - 1) : Promise.resolve({});
  const t_ms = Date.now();
  const rows = sets.map((s) => ({
    label,
    tick: i,
    t_ms,
    engine: s.engine,
    procs: s.own.map((p) => ({ ...p, u: rusage(p.pid) as Usage | null })),
    shared: s.shared.map((p) => ({ ...p, u: rusage(p.pid) as Usage | null })),
  }));
  const power = await powerP;
  for (const r of rows) {
    writer.write(
      JSON.stringify({ ...r, top: Object.fromEntries(r.procs.map((p) => [p.pid, power[p.pid] ?? null])) }) + "\n",
    );
  }
  await writer.flush();
  if (i < ticks) {
    const wait = every * 1000 - (Date.now() - started);
    if (wait > 0) await Bun.sleep(wait);
  }
}
await writer.end();
