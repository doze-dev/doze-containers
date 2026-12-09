// report.ts FILE.jsonl...: what sample.ts recorded, summed per engine per window. Prints one JSON object per
// (label, engine) line:
//   footprint_mb / resident_mb   the engine's processes summed at each tick: median, min, max
//   cpu_pct, idle_wakeups_s, intr_wakeups_s, energy_mw
//                                per interval between ticks (each PID's difference, where it lived through both):
//                                median, min, max of the intervals, and `mean` over the whole window
//   top_power                    `top`'s POWER summed over the engine's processes: median, min, max
//   roles                        which processes were counted, and the most PIDs seen in one role
//   shared_mb                    Colima's usernet (one for all profiles), apart: median footprint
type U = { cpu_ns: number; idle_wakeups: number; intr_wakeups: number; energy_nj: number; footprint: number; resident: number };
type P = { pid: number; role: string; u: U | null };
type Row = { label: string; tick: number; t_ms: number; engine: string; procs: P[]; shared: P[]; top: Record<string, { power: number } | null> };

const rows: Row[] = [];
for (const f of process.argv.slice(2)) {
  for (const line of (await Bun.file(f).text()).split("\n")) if (line.trim()) rows.push(JSON.parse(line));
}
const stat = (xs: number[]) => {
  const s = [...xs].sort((a, b) => a - b);
  if (s.length === 0) return null;
  const mid = s.length >> 1;
  const median = s.length % 2 ? s[mid]! : (s[mid - 1]! + s[mid]!) / 2;
  const r = (x: number) => Math.round(x * 100) / 100;
  return { median: r(median), min: r(s[0]!), max: r(s[s.length - 1]!), n: s.length };
};
const MB = 1 << 20;
const groups = new Map<string, Row[]>();
for (const r of rows) {
  const k = `${r.label}\t${r.engine}`;
  groups.set(k, [...(groups.get(k) ?? []), r]);
}
for (const [k, g] of groups) {
  g.sort((a, b) => a.tick - b.tick);
  const [label, engine] = k.split("\t");
  const live = (r: Row) => r.procs.filter((p) => p.u);
  const fp = g.map((r) => live(r).reduce((s, p) => s + p.u!.footprint, 0) / MB);
  const rss = g.map((r) => live(r).reduce((s, p) => s + p.u!.resident, 0) / MB);
  const iv = { cpu: [] as number[], idle: [] as number[], intr: [] as number[], mw: [] as number[] };
  const tot = { cpu: 0, idle: 0, intr: 0, nj: 0, ms: 0 };
  for (let i = 1; i < g.length; i++) {
    const a = g[i - 1]!;
    const b = g[i]!;
    const dt = b.t_ms - a.t_ms;
    const before = new Map(live(a).map((p) => [p.pid, p.u!]));
    let cpu = 0, idle = 0, intr = 0, nj = 0;
    for (const p of live(b)) {
      const u0 = before.get(p.pid);
      if (!u0) continue;
      cpu += p.u!.cpu_ns - u0.cpu_ns;
      idle += p.u!.idle_wakeups - u0.idle_wakeups;
      intr += p.u!.intr_wakeups - u0.intr_wakeups;
      nj += p.u!.energy_nj - u0.energy_nj;
    }
    iv.cpu.push((cpu / (dt * 1e6)) * 100);
    iv.idle.push(idle / (dt / 1000));
    iv.intr.push(intr / (dt / 1000));
    iv.mw.push(nj / dt / 1000);
    Object.assign(tot, { cpu: tot.cpu + cpu, idle: tot.idle + idle, intr: tot.intr + intr, nj: tot.nj + nj, ms: tot.ms + dt });
  }
  const power = g.slice(0, -1).map((r) => r.procs.reduce((s, p) => s + (r.top[p.pid]?.power ?? 0), 0));
  const roles: Record<string, number> = {};
  for (const r of g) {
    const count: Record<string, number> = {};
    for (const p of live(r)) count[p.role] = (count[p.role] ?? 0) + 1;
    for (const [role, n] of Object.entries(count)) roles[role] = Math.max(roles[role] ?? 0, n);
  }
  const shared = g.map((r) => r.shared.filter((p) => p.u).reduce((s, p) => s + p.u!.footprint, 0) / MB);
  const r2 = (x: number) => Math.round(x * 100) / 100;
  const mean = tot.ms
    ? { cpu_pct: r2((tot.cpu / (tot.ms * 1e6)) * 100), idle_wakeups_s: r2(tot.idle / (tot.ms / 1000)),
        intr_wakeups_s: r2(tot.intr / (tot.ms / 1000)), energy_mw: r2(tot.nj / tot.ms / 1000) }
    : null;
  console.log(JSON.stringify({
    label, engine, seconds: Math.round(tot.ms / 1000), ticks: g.length,
    footprint_mb: stat(fp), resident_mb: stat(rss),
    cpu_pct: stat(iv.cpu), idle_wakeups_s: stat(iv.idle), intr_wakeups_s: stat(iv.intr), energy_mw: stat(iv.mw),
    mean, top_power: stat(power), roles, shared_mb: shared.some((x) => x > 0) ? stat(shared) : null,
  }));
}
