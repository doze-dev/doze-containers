// unread-stream.ts: streams that must not stop one another, against a real engine (run it after a change to sessions,
// to the hub or to the VM helper).
//
//   DOCKER_HOST=unix://.../docker.sock bun unread-stream.ts
//
// 1. A client reads nothing of an endless output (`docker exec`, `docker run`): execs in another container go on.
// 2. Two clients of one published port read nothing (the first goes over TCP, the second over vsock): the same.
// 3. `docker run -i ... cat` and `docker exec -i ... cat` give back all of 20 MB that is piped in.
//
// Until 26 December each of these stopped every exec of the VM (crates/doze-session/NOTES.md). Every command has a time
// limit. It makes the containers doze-unread-* and removes them; exits 1 if anything failed. Name the socket of an
// engine of your own: there is no default.
import { spawn } from "node:child_process";
import { connect } from "node:net";

const IMAGE = process.env.IMAGE ?? "public.ecr.aws/docker/library/alpine:3.20";
const BOX = "doze-unread-box";
const LOUD = "doze-unread-loud";
const PORT = Number(process.env.PORT ?? 28912);
const SIZE = 20 * 1024 * 1024;
const PATIENCE_MS = 20_000;
if (!process.env.DOCKER_HOST) {
  console.error("set DOCKER_HOST to the socket of an engine of your own");
  process.exit(2);
}

type Result = { code: number | null; out: Buffer; late: boolean };

/** Runs docker with `input` piped in, for at most PATIENCE_MS. */
function docker(args: string[], input?: Buffer): Promise<Result> {
  const child = spawn("docker", args, { stdio: ["pipe", "pipe", "inherit"] });
  const pieces: Buffer[] = [];
  let late = false;
  const limit = setTimeout(() => {
    late = true;
    child.kill("SIGKILL");
  }, PATIENCE_MS);
  child.stdin.on("error", () => {}); // the command may end before it has read everything
  child.stdin.end(input);
  child.stdout.on("data", (piece) => pieces.push(piece));
  return new Promise((done) =>
    child.on("close", (code) => {
      clearTimeout(limit);
      done({ code, out: Buffer.concat(pieces), late });
    }),
  );
}

let failed = 0;
function check(what: string, ok: boolean, result: Result) {
  if (!ok) failed += 1;
  const why = ok ? "" : ` (${result.late ? "HUNG" : `exit ${result.code}`}, ${result.out.length} bytes)`;
  console.log(`${ok ? "ok  " : "FAIL"} ${what}${why}`);
}

async function neighbour(what: string) {
  const said = await docker(["exec", BOX, "echo", "hi"]);
  check(what, said.code === 0 && said.out.toString() === "hi\n", said);
}

await docker(["rm", "-f", BOX, LOUD]);
const box = await docker(["run", "-d", "--name", BOX, IMAGE, "sleep", "600"]);
check("a container to exec in", box.code === 0, box);

for (const loud of [
  ["exec", BOX, "cat", "/dev/zero"],
  ["run", "--rm", "--name", LOUD, IMAGE, "cat", "/dev/zero"],
]) {
  const unread = spawn("docker", loud, { stdio: ["ignore", "pipe", "inherit"] });
  unread.stdout.once("data", () => unread.stdout.pause());
  await Bun.sleep(3000);
  for (let n = 1; n <= 3; n++) await neighbour(`exec ${n} beside an unread docker ${loud[0]}`);
  unread.kill("SIGKILL");
  await docker(["rm", "-f", LOUD]);
  await neighbour(`exec after the unread docker ${loud[0]} left`);
}

const served = await docker(["run", "-d", "--name", LOUD, "-p", `127.0.0.1:${PORT}:8001`, IMAGE, "nc", "-lk", "-p", "8001", "-e", "cat", "/dev/zero"]);
check("a container with an endless published port", served.code === 0, served);
await Bun.sleep(1000);
let reached = 0;
const clients = [0, 1].map(() => {
  const client = connect(PORT, "127.0.0.1");
  client.on("error", () => {});
  client.once("data", () => {
    reached += 1;
    client.pause();
  });
  return client;
});
await Bun.sleep(3000);
check(`both clients were served (${reached})`, reached === 2, served);
for (let n = 1; n <= 3; n++) await neighbour(`exec ${n} beside two unread clients of a port`);
for (const client of clients) client.destroy();
await neighbour("exec after the clients left");
await docker(["rm", "-f", LOUD]);

const data = Buffer.alloc(SIZE, "every byte comes back\n");
for (const echo of [
  ["run", "--rm", "-i", IMAGE, "cat"],
  ["exec", "-i", BOX, "cat"],
]) {
  const back = await docker(echo, data);
  check(`docker ${echo[0]} -i cat gives back ${SIZE} bytes`, back.code === 0 && back.out.equals(data), back);
}

await docker(["rm", "-f", BOX, LOUD]);
process.exit(failed === 0 ? 0 : 1);
