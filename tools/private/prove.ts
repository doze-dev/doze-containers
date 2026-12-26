// Proves, with a real virtual machine, that nothing the engine keeps can be read by another account of this Mac: it starts
// an engine in a home of its own, pulls, runs, builds and commits with docker, and after each step looks at the modes of
// everything under the home. Then it opens the folders as an older engine left them and starts the engine again. Run by
// hand, since it needs a set of the engine (docs/development.md, "Run what you build") and the network:
//
//   bun tools/private/prove.ts <folder of the set> <dzc>
//
// It uses nothing of the engine you use, opens nothing, and removes what it made.

import { spawn, spawnSync, type ChildProcess } from "node:child_process";
import { chmodSync, existsSync, lstatSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { join, relative } from "node:path";

const [set, dzc] = process.argv.slice(2);
if (!set || !dzc) {
  console.error("usage: bun tools/private/prove.ts <folder of the set> <dzc>");
  process.exit(2);
}
// /tmp: a socket's path has to fit.
const home = realpathSync(mkdtempSync("/tmp/dzprove-"));
const containers = join(home, "containers");
const run = join(containers, "run");
const env = {
  ...process.env,
  DOZE_HOME: home,
  DOZE_ZONE: "off",
  DOZE_CONTAINERS_RUN: run,
  DOCKER_HOST: `unix://${join(run, "docker.sock")}`,
  DOCKER_CONFIG: join(home, "docker-config"),
};
delete (env as Record<string, string | undefined>).DOCKER_CONTEXT;
let failed = 0;

/** What another account can reach under `top` by its modes: open itself, below folders that let others pass. */
function reachable(top: string): string[] {
  const found: string[] = [];
  const look = [top];
  while (look.length) {
    const path = look.pop()!;
    const meta = lstatSync(path, { throwIfNoEntry: false });
    if (!meta || meta.isSymbolicLink() || (meta.mode & 0o077) === 0) continue;
    found.push(relative(top, path) || ".");
    if (meta.isDirectory()) look.push(...readdirSync(path).map((n) => join(path, n)));
  }
  return found.sort();
}

function check(what: string, ok: boolean, more = "") {
  if (!ok) failed++;
  console.log(`${ok ? "ok  " : "FAIL"} ${what}${more ? `: ${more}` : ""}`);
}

function closed(after: string, but: string[] = []) {
  const open = reachable(containers).filter((p) => !but.includes(p));
  check(`after ${after}, nothing is open to others`, open.length === 0, open.slice(0, 10).join(", "));
}

function sh(cmd: string, args: string[], input?: string) {
  const r = spawnSync(cmd, args, { env, input, encoding: "utf8", timeout: 300_000 });
  return { code: r.status ?? -1, out: (r.stdout ?? "").trim(), err: (r.stderr ?? "").trim() };
}

function docker(...args: string[]) {
  const r = sh("docker", args);
  if (r.code !== 0) check(`docker ${args.join(" ")}`, false, r.err);
  return r;
}

let daemon: ChildProcess | undefined;
async function start() {
  daemon = spawn(join(set, "doze-containerd"), ["--home", home, "--run", run, "--no-names", "--idle-exit-secs", "never"], { env, stdio: "ignore" });
  for (let n = 0; n < 200 && !existsSync(join(run, "docker.sock")); n++) await Bun.sleep(50);
  if (!existsSync(join(run, "docker.sock"))) throw new Error("the daemon did not start");
  await Bun.sleep(300);
}

async function stop() {
  const r = sh(dzc, ["engine", "stop", "--force"]);
  if (r.code !== 0) check("dzc engine stop --force", false, r.err);
  for (let n = 0; n < 200 && daemon?.exitCode === null; n++) await Bun.sleep(50);
  // Only the daemon started here, if it did not end by itself.
  if (daemon?.exitCode === null) daemon.kill();
}

const mode = (p: string) => (lstatSync(join(containers, p)).mode & 0o7777).toString(8);

try {
  mkdirSync(join(home, "shared"));
  writeFileSync(join(home, "shared/names-off"), "");
  mkdirSync(env.DOCKER_CONFIG);
  chmodSync(home, 0o755);
  await start();
  closed("a start");
  docker("pull", "-q", "alpine:3.20");
  closed("a pull");
  docker("volume", "create", "kept");
  docker("run", "--name", "one", "-e", "PASSWORD=x", "-v", "kept:/kept", "alpine:3.20", "sh", "-c", "echo said; echo v > /kept/v");
  // A program that is not root, in a volume and in its own files.
  const plain = docker("run", "--rm", "--user", "1000:1000", "--tmpfs", "/t", "alpine:3.20", "sh", "-c", "cat /etc/os-release > /t/x && id -u");
  check("a program that is not root runs", plain.out === "1000", plain.out);
  closed("a run");
  const context = join(home, "context");
  mkdirSync(context);
  writeFileSync(join(context, "Dockerfile"), "FROM alpine:3.20\nRUN apk add -q libcap && cp /bin/busybox /ping2 && setcap cap_net_raw+ep /ping2\nEXPOSE 7000\n");
  docker("build", "-q", "-t", "built", context);
  closed("a build");
  // A build a moment ago: its idle builder holds nothing back.
  docker("rm", "one");
  const slept = sh(dzc, ["sleep"]);
  check("dzc sleep right after a build", slept.code === 0, slept.err);
  // setcap's attribute through a commit and through the old builder.
  docker("run", "--name", "capable", "built", "sh", "-c", "cp /bin/busybox /ping3 && setcap cap_net_raw+ep /ping3");
  docker("commit", "capable", "committed");
  const kept = docker("run", "--rm", "committed", "getcap", "/ping3");
  check("docker commit keeps setcap's attribute", kept.out.includes("cap_net_raw"), kept.out);
  writeFileSync(join(context, "Dockerfile"), "FROM built AS a\nFROM built\nCOPY --from=a /ping2 /ping4\nRUN cp /bin/busybox /ping5 && setcap cap_net_raw+ep /ping5\n");
  (env as Record<string, string>).DOCKER_BUILDKIT = "0";
  docker("build", "-q", "-t", "classic", context);
  const old = docker("run", "--rm", "classic", "getcap", "/ping4", "/ping5");
  check("the old builder keeps it, copied and made", (old.out.match(/cap_net_raw/g) ?? []).length === 2, old.out);
  const warned = docker("run", "-d", "--gpus", "all", "--name", "slow", "-l", "dev.doze.ready-within=30", "-p", "127.0.0.1:0:8000", "built", "sleep", "600");
  check("--gpus and a bare ready-within are warned of", /--gpus is accepted/.test(warned.err) && /30 milliseconds/.test(warned.err), warned.err);
  const ps = docker("ps", "--format", "{{.Ports}}");
  check("docker ps has the exposed port", /7000\/tcp/.test(ps.out), ps.out);
  docker("rm", "-f", "slow", "capable");
  docker("run", "-d", "--name", "late", "-p", "127.0.0.1:0:8000", "alpine:3.20", "sleep", "600");
  const port = docker("port", "late", "8000").out.split(":").pop();
  const began = Date.now();
  const page = await fetch(`http://127.0.0.1:${port}/`, { headers: { accept: "text/html" }, signal: AbortSignal.timeout(20_000) }).catch((e) => e as Error);
  const text = page instanceof Response ? `${page.status} ${await page.text()}` : String(page);
  check("a browser is told that the program starts", text.startsWith("503") && text.includes("This service is starting"), `${Date.now() - began} ms ${text.slice(0, 60)}`);
  await stop();
  closed("a stop");
  // As an older engine left it.
  for (const p of ["", "data", "run", "logs", ...readdirSync(join(containers, "data")).map((n) => `data/${n}`)])
    if (lstatSync(join(containers, p)).isDirectory()) chmodSync(join(containers, p), 0o755);
  const before = ["data", "run", "logs"].map(mode).join(" ");
  const files = reachable(containers).length;
  await start();
  console.log(`     an older engine's folders: data run logs ${before}, ${files} files and folders open; now ${["data", "run", "logs"].map(mode).join(" ")}`);
  // Beside them is only where dzc puts an engine's programs, and the lock it installs them under.
  closed("the next start", [".", "engine", "engine/.install.lock"]);
  const value = docker("run", "--rm", "-v", "kept:/kept", "alpine:3.20", "cat", "/kept/v");
  check("its volume is still there", value.out === "v", value.out);
  console.log(readFileSync(join(containers, "logs/engine.log"), "utf8").split("\n").filter((l) => l.includes("this account only")).join("\n"));
} finally {
  await stop();
  rmSync(home, { recursive: true, force: true });
}
console.log(failed ? `${failed} failed` : "all of it holds");
process.exit(failed ? 1 : 0);
