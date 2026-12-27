// stream-losses.ts: bytes that must arrive and containers that must stop, against a real engine (run it after a change
// to the agent's streams, the hub or the published ports).
//
//   DOCKER_HOST=unix://.../docker.sock DZC=.../dzc DOZE_HOME=... bun stream-losses.ts [name of a check]...
//
// asleep:  an upload into a sleeping container arrives whole.
// start:   `docker exec` and `docker run` that print megabytes at once lose none of their first ones.
// paused:  a client that reads nothing for 15 s of a process that ended by itself gets all of it then.
// unread:  a container whose attached client does not read stops, and `docker rm -f` works beside an unread exec.
// ended:   `docker stop` works on a container whose process has ended and whose output is not read.
// restart: `docker restart` and a restart policy bring a container back beside an unread exec.
// nextrun: a client that did not read one run does not touch the log or the clients of the next.
// left:    clients that leave uploads nobody reads are noticed (about 80 s; DAEMON=pid counts its threads).
// held:    `dzc engine stop --force` works after `docker rm -f` beside an unread exec. It ends the daemon, so it is last,
//          and needs DZC, the `dzc` of the same home.
//
// Every command has a time limit. It makes the containers doze-loss-* and removes them; exits 1 if anything failed. Name
// the socket of an engine of your own: there is no default.
import { spawn } from "node:child_process";
import { connect, type Socket } from "node:net";

const IMAGE = process.env.IMAGE ?? "public.ecr.aws/docker/library/alpine:3.20";
const PORT = Number(process.env.PORT ?? 28914);
const BOX = "doze-loss-box";
if (!process.env.DOCKER_HOST) {
  console.error("set DOCKER_HOST to the socket of an engine of your own");
  process.exit(2);
}
let failed = false;
const say = (ok: boolean, what: string) => {
  failed ||= !ok;
  console.log(ok ? "ok    " : "FAILED", what);
};

/** Runs docker; its output is not read for the first `pause` ms. */
function docker(args: string[], pause = 0, limit = 40_000): Promise<{ code: number | null; out: Buffer; ms: number }> {
  const began = Date.now();
  const child = spawn("docker", args, { stdio: ["ignore", "pipe", "pipe"] });
  const pieces: Buffer[] = [];
  const timer = setTimeout(() => child.kill("SIGKILL"), limit);
  setTimeout(() => child.stdout.on("data", (b: Buffer) => pieces.push(b)), pause);
  child.stderr.resume();
  return new Promise((done) =>
    child.on("close", (code) => {
      clearTimeout(timer);
      done({ code, out: Buffer.concat(pieces), ms: Date.now() - began });
    }),
  );
}
const text = async (...args: string[]) => (await docker(args)).out.toString().trim();
const until = async (what: () => Promise<boolean>, ms: number) => {
  for (const end = Date.now() + ms; Date.now() < end; await Bun.sleep(300)) if (await what()) return true;
  return false;
};

/** A client that does not read what docker writes: the pipe fills, and docker stops reading its stream. */
const unread = (...args: string[]) => spawn("docker", args, { stdio: ["ignore", "pipe", "ignore"] });

const checks: Record<string, () => Promise<void>> = {
  async asleep() {
    const name = "doze-loss-asleep";
    await docker(["run", "-d", "--name", name, "--label", "dev.doze.sleep=1", "-p", `127.0.0.1:${PORT}:8001`, IMAGE, "nc", "-lk", "-p", "8001", "-e", "wc", "-c"]);
    for (const size of [70_000, 3_000_000]) {
      await Bun.sleep(6000); // it sleeps after one second without a use
      const answer = await new Promise<string>((done) => {
        let said = "";
        const c = connect({ port: PORT, host: "127.0.0.1", allowHalfOpen: true }, () => c.end(Buffer.alloc(size, 7)));
        c.setTimeout(20_000, () => c.destroy());
        c.on("data", (b) => (said += b)).on("error", (e) => (said += e)).on("close", () => done(said.trim()));
      });
      say(answer === String(size), `asleep: ${size} bytes sent, ${answer} arrived`);
    }
  },
  async start() {
    const some = async (n: number, size: number, args: string[]) => {
      let short = 0;
      for (let i = 0; i < n; i += 4) {
        const all = await Promise.all([1, 2, 3, 4].map(() => docker([...args, "sh", "-c", `head -c ${size} /dev/zero; echo -n end`])));
        short += all.filter((r) => r.out.length !== size + 3 || r.code !== 0).length;
      }
      say(short === 0, `start: ${short} of ${n} \`docker ${args[0]}\` of ${size} bytes came short`);
    };
    await some(400, 3_000_000, ["exec", BOX]);
    await some(200, 8_000_000, ["run", "--rm", IMAGE]);
    await docker(["run", "--name", "doze-loss-log", "-d", IMAGE, "sh", "-c", "seq 1 300000"]);
    await docker(["wait", "doze-loss-log"]);
    const lines = (await text("logs", "doze-loss-log")).split("\n");
    say(lines.length === 300_000 && lines[0] === "1", `start: the log has ${lines.length} of 300000 lines, from ${lines[0]}`);
  },
  async paused() {
    for (const args of [["exec", BOX], ["run", "--rm", IMAGE]]) {
      const r = await docker([...args, "sh", "-c", "head -c 6000000 /dev/zero; echo -n end"], 15_000);
      say(r.code === 0 && r.out.length === 6_000_003, `paused: \`docker ${args[0]}\` gave ${r.out.length} of 6000003 bytes, exit ${r.code}`);
    }
  },
  async unread() {
    const name = "doze-loss-unread";
    const loud = unread("run", "--name", name, IMAGE, "sh", "-c", "yes | head -c 60000000; cat /dev/zero");
    await Bun.sleep(3000);
    const follower = docker(["logs", "-f", "--tail", "1", name], 0, 25_000);
    await Bun.sleep(1000);
    const stop = await docker(["stop", "-t", "1", name]);
    say(stop.code === 0 && stop.ms < 9000, `unread: docker stop took ${stop.ms} ms, exit ${stop.code}`);
    const followed = await Promise.race([follower.then((r) => r.code), Bun.sleep(5000)]);
    say(followed === 0, `unread: docker logs -f ended with the container (${followed})`);
    say((await text("inspect", "-f", "{{.State.Status}} {{.State.ExitCode}}", name)) === "exited 137", "unread: it is exited, 137");
    loud.kill("SIGKILL");
    await docker(["start", name]);
    say((await text("inspect", "-f", "{{.State.Status}}", name)) === "running", "unread: it starts again");
    const exec = unread("exec", name, "cat", "/dev/zero");
    await Bun.sleep(2000);
    const rm = await docker(["rm", "-f", name]);
    say(rm.code === 0 && rm.ms < 12_000, `unread: docker rm -f took ${rm.ms} ms, exit ${rm.code}`);
    exec.kill("SIGKILL");
  },
  async ended() {
    const name = "doze-loss-ended";
    // The rest of the first one's output waits in the engine, of the second one's in the agent.
    for (const script of ["head -c 2400000 /dev/zero", "cat /dev/zero & sleep 2"]) {
      const loud = unread("run", "--name", name, IMAGE, "sh", "-c", script);
      await Bun.sleep(4000);
      const [was, processes] = [await text("inspect", "-f", "{{.State.Status}}", name), (await text("top", name)).split("\n").length - 1];
      const stop = await docker(["stop", "-t", "1", name]);
      say(stop.code === 0 && stop.ms < 9000, `ended: \`${script}\`, ${was} with ${processes} processes: docker stop took ${stop.ms} ms, exit ${stop.code}`);
      say((await text("inspect", "-f", "{{.State.Status}} {{.State.ExitCode}}", name)) === "exited 0", "ended: it is exited, 0");
      loud.kill("SIGKILL");
      await docker(["rm", "-f", name]);
    }
  },
  async restart() {
    const name = "doze-loss-restart";
    await docker(["run", "-d", "--name", name, IMAGE, "sleep", "100000"]);
    let exec = unread("exec", name, "cat", "/dev/zero");
    await Bun.sleep(2000);
    const again = await docker(["restart", "-t", "2", name]);
    const state = await text("inspect", "-f", "{{.State.Status}} {{.State.ExitCode}}", name);
    say(again.code === 0 && state === "running 0", `restart: docker restart took ${again.ms} ms, exit ${again.code}; it is ${state}`);
    exec.kill("SIGKILL");
    await docker(["rm", "-f", name]);
    await docker(["run", "-d", "--name", name, "--restart", "always", IMAGE, "sleep", "5"]);
    exec = unread("exec", name, "cat", "/dev/zero");
    const back = await until(async () => /^running [1-9]/.test(await text("inspect", "-f", "{{.State.Status}} {{.RestartCount}}", name)), 15_000);
    say(back, "restart: its policy brings it back while the exec is not read");
    exec.kill("SIGKILL");
  },
  async nextrun() {
    const name = "doze-loss-next";
    // The first run prints less than the engine takes ahead, in more pieces than it queues for one client.
    const first = "touch /ran; i=0; while [ $i -lt 12500 ]; do echo first-$i-xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx; i=$((i+1)); done; echo first-end";
    const script = `if [ -e /ran ]; then while :; do echo next; sleep 0.2; done; else ${first}; fi`;
    const stuck = unread("run", "--name", name, "--restart", "always", IMAGE, "sh", "-c", script);
    const back = await until(async () => Number(await text("inspect", "-f", "{{.RestartCount}}", name)) > 0, 40_000);
    say(back, "nextrun: it was started again by its policy");
    const follower = spawn("docker", ["logs", "-f", name], { stdio: ["ignore", "pipe", "ignore"] });
    const reader = spawn("docker", ["attach", "--no-stdin", name], { stdio: ["ignore", "pipe", "ignore"] });
    let [log, attached] = ["", ""];
    follower.stdout.on("data", (b) => (log += b));
    reader.stdout.on("data", (b) => (attached += b));
    await Bun.sleep(2000);
    stuck.kill("SIGKILL");
    await Bun.sleep(1000);
    const before = [log.length, attached.length];
    await Bun.sleep(2000);
    say(follower.exitCode === null && log.length > before[0], "nextrun: docker logs -f goes on after the first run's client left");
    say(reader.exitCode === null && attached.length > before[1], "nextrun: so does docker attach");
    say(!attached.includes("first"), "nextrun: the attached client gets nothing of the first run");
    const lines = log.split("\n");
    const last = lines.findLastIndex((l) => l.startsWith("first"));
    say(lines[last] === "first-end" && !lines.slice(0, last).includes("next"), "nextrun: the log has all of the first run before the next");
    follower.kill();
    reader.kill();
  },
  async left() {
    const name = "doze-loss-left";
    // Takes connections, and reads none of them.
    await docker(["run", "-d", "--name", name, "-p", `127.0.0.1:${PORT + 1}:8002`, IMAGE, "nc", "-lk", "-p", "8002", "-e", "sleep", "10000"]);
    const threads = async () => (await new Response(Bun.spawn(["ps", "-M", "-p", process.env.DAEMON ?? "0"]).stdout).text()).trim().split("\n").length - 1;
    await Bun.sleep(1000);
    const before = await threads();
    const clients: Socket[] = [];
    for (let i = 0; i < 20; i++) {
      const c = connect(PORT + 1, "127.0.0.1");
      c.on("error", () => {});
      c.write(Buffer.alloc(3_000_000));
      clients.push(c);
    }
    await Bun.sleep(3000);
    const during = await threads();
    clients.forEach((c) => c.destroy());
    const gone = await until(async () => (await threads()) <= before + 3, 90_000);
    say(gone, `left: ${before} threads before, ${during} with 20 stuck uploads, ${await threads()} after they left`);
  },
  async held() {
    const name = "doze-loss-held";
    await docker(["run", "-d", "--name", name, IMAGE, "sleep", "100000"]);
    unread("exec", name, "cat", "/dev/zero");
    await Bun.sleep(2000);
    const rm = await docker(["rm", "-f", name]);
    say(rm.code === 0, `held: docker rm -f, exit ${rm.code}`);
    await clean();
    const stop = Bun.spawnSync([process.env.DZC ?? "dzc-is-not-named", "engine", "stop", "--force"], { timeout: 60_000 });
    say(stop.exitCode === 0, `held: dzc engine stop --force, exit ${stop.exitCode} ${stop.stderr.toString().trim()}`);
  },
};

const names = process.argv.slice(2);
if (process.env.DZC === undefined && (!names.length || names.includes("held"))) {
  console.error("held needs DZC, the dzc of the same home (DOZE_HOME, DOZE_CONTAINERS_RUN); or name the other checks");
  process.exit(2);
}
const MADE = ["box", "asleep", "log", "unread", "ended", "restart", "next", "left", "held"].map((n) => `doze-loss-${n}`);
const clean = () => docker(["rm", "-f", ...MADE]);
await clean();
await docker(["run", "-d", "--name", BOX, IMAGE, "sleep", "100000"], 0, 120_000);
for (const name of names.length ? names : Object.keys(checks)) await checks[name]();
await clean();
process.exit(failed ? 1 : 0);
