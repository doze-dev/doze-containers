// The workspace as the planner sees it, read from the members' manifests alone (no cargo, no network): each member's
// folder and the members it depends on. `guard.test.ts` holds this to `cargo metadata` where cargo is there.

export type Workspace = {
  /** member name -> its folder, relative to the root (`crates/doze-guest`). */
  dirs: Map<string, string>;
  /** member name -> the members it is built from: normal and build dependencies, every target. */
  builds: Map<string, Set<string>>;
  /** member name -> the members only its tests, examples and benches use (dev-dependencies). */
  dev: Map<string, Set<string>>;
};

type Table = Record<string, unknown>;

/** The package names in a manifest's dependency tables of these kinds, the `[target.*]` ones included. */
function depsOf(manifest: Table, kinds: string[]): string[] {
  const tables: Table[] = [];
  const take = (o: Table) => {
    for (const k of kinds) if (o[k]) tables.push(o[k] as Table);
  };
  take(manifest);
  for (const target of Object.values((manifest.target ?? {}) as Record<string, Table>)) take(target);
  const out: string[] = [];
  for (const t of tables)
    for (const [key, v] of Object.entries(t)) out.push(typeof v === "object" && v && "package" in v ? String((v as { package: string }).package) : key);
  return out;
}

/** The members and their edges. `manifests` maps a member's folder to its Cargo.toml text. */
export function workspace(manifests: Map<string, string>): Workspace {
  const parsed = new Map<string, Table>();
  const dirs = new Map<string, string>();
  for (const [dir, text] of manifests) {
    const t = Bun.TOML.parse(text) as Table;
    const name = (t.package as { name?: string } | undefined)?.name;
    if (!name) continue;
    dirs.set(name, dir);
    parsed.set(name, t);
  }
  const members = (names: string[]) => new Set(names.filter((n) => dirs.has(n)));
  const builds = new Map<string, Set<string>>();
  const dev = new Map<string, Set<string>>();
  for (const [name, t] of parsed) {
    builds.set(name, members(depsOf(t, ["dependencies", "build-dependencies"])));
    dev.set(name, members(depsOf(t, ["dev-dependencies"])));
  }
  return { dirs, builds, dev };
}

/** `start` and everything reachable from it along `edges`. */
function reach(start: Iterable<string>, edges: (n: string) => Iterable<string>): Set<string> {
  const seen = new Set<string>(start);
  const todo = [...seen];
  for (let n = todo.pop(); n !== undefined; n = todo.pop())
    for (const m of edges(n))
      if (!seen.has(m)) {
        seen.add(m);
        todo.push(m);
      }
  return seen;
}

/** A member and every member it is built from, directly or not (what its program contains). */
export function builtFrom(ws: Workspace, member: string): Set<string> {
  return reach([member], (n) => ws.builds.get(n) ?? []);
}

/** The members whose build or tests a source change to any of `changed` reaches: those members and every member that
 * depends on one of them, by any kind of edge, directly or not. */
export function reached(ws: Workspace, changed: Iterable<string>): Set<string> {
  const users = new Map<string, Set<string>>();
  for (const edges of [ws.builds, ws.dev])
    for (const [name, deps] of edges)
      for (const d of deps) users.set(d, (users.get(d) ?? new Set()).add(name));
  return reach(changed, (n) => users.get(n) ?? []);
}
