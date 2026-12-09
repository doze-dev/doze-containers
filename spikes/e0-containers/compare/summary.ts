// summary.ts RAW_DIR TAG...: every pass's numbers in one JSON document (stdout), for docs/compare/colima.md and the
// site: the sampled windows (report.ts), the first requests, the cold starts and the disk, per pass TAG.
import { readdirSync } from "node:fs";
import { join } from "node:path";

const [dir, ...tags] = process.argv.slice(2);
if (!dir || tags.length === 0) {
  console.error("usage: summary.ts RAW_DIR TAG...");
  process.exit(2);
}
const lines = async (f: string) =>
  (await Bun.file(f).exists()) ? (await Bun.file(f).text()).split("\n").filter(Boolean).map((l) => JSON.parse(l)) : [];
const stat = (xs: number[]) => {
  const s = [...xs].sort((a, b) => a - b);
  if (!s.length) return null;
  const m = s.length >> 1;
  return { median: s.length % 2 ? s[m] : (s[m - 1] + s[m]) / 2, min: s[0], max: s[s.length - 1], n: s.length, runs: xs };
};
const passes: Record<string, unknown> = {};
for (const tag of tags) {
  const windows = readdirSync(dir)
    .filter((f) => f.startsWith(`${tag}-`) && f.endsWith(".jsonl") && !/-(first|cold|disk)\.jsonl$/.test(f))
    .map((f) => join(dir, f));
  const rep = Bun.spawnSync(["bun", join(import.meta.dir, "report.ts"), ...windows], { stdout: "pipe" });
  const sampled = rep.stdout.toString().split("\n").filter(Boolean).map((l) => JSON.parse(l));
  const first = await lines(join(dir, `${tag}-first.jsonl`));
  const cold = await lines(join(dir, `${tag}-cold.jsonl`));
  const by = <T extends { engine: string }>(xs: T[]) =>
    xs.reduce<Record<string, T[]>>((a, x) => ((a[x.engine] ??= []).push(x), a), {});
  passes[tag] = {
    uptime: (await Bun.file(join(dir, `${tag}-uptime.txt`)).text().catch(() => "")).trim().split("\n"),
    windows: sampled,
    first_request_ms: Object.fromEntries(
      Object.entries(by(first)).map(([e, xs]) => [e, { ...stat(xs.map((x: any) => x.first_request_ms)), seen: xs }]),
    ),
    cold_start_ms: Object.fromEntries(Object.entries(by(cold)).map(([e, xs]) => [e, stat(xs.map((x: any) => x.cold_start_ms))])),
    disk_mb: await lines(join(dir, `${tag}-disk.jsonl`)),
  };
}
const env = await lines(join(dir, "env.jsonl"));
// `bench.sh vm-asleep`: a doze engine with a 30 s warm window (not the default), the first request after its VM slept.
const vmAsleep = await lines(join(dir, "vmsleep-first.jsonl"));
console.log(
  JSON.stringify(
    {
      measured: new Date().toISOString().slice(0, 10),
      env: env[0] ?? null,
      passes,
      doze_vm_asleep_first_request_ms: vmAsleep.length
        ? { ...stat(vmAsleep.map((x: any) => x.first_request_ms)), seen: vmAsleep, warm_secs: 30 }
        : null,
    },
    null,
    1,
  ),
);
