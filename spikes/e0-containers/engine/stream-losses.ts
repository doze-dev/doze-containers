// stream-losses.ts: bytes that must arrive and containers that must stop, against a real engine (run it after a change
// to the agent's streams, the hub or the published ports).
//
//   DOCKER_HOST=unix://.../docker.sock bun stream-losses.ts [name of a check]...
//
// asleep:  an upload into a sleeping container arrives whole.
// start:   `docker exec` and `docker run` that print megabytes at once lose none of their first ones.
// paused:  a client that reads nothing for 15 s of a process that ended by itself gets all of it then.
// unread:  a container whose attached client does not read stops, and `docker rm -f` works beside an unread exec.
// left:    clients that leave uploads nobody reads are noticed (about 80 s; DAEMON=pid counts its threads).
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
    const loud = unread("run", "--name", name, IMAGE, "cat", "/dev/zero");
    await Bun.sleep(3000);
    const stop = await docker(["stop", "-t", "1", name]);
    say(stop.code === 0 && stop.ms < 9000, `unread: docker stop took ${stop.ms} ms, exit ${stop.code}`);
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
};

const names = process.argv.slice(2);
const clean = () => docker(["rm", "-f", BOX, "doze-loss-asleep", "doze-loss-log", "doze-loss-unread", "doze-loss-left"]);
await clean();
await docker(["run", "-d", "--name", BOX, IMAGE, "sleep", "100000"], 0, 120_000);
for (const name of names.length ? names : Object.keys(checks)) await checks[name]();
await clean();
process.exit(failed ? 1 : 0);
