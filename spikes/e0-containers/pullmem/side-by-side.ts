#!/usr/bin/env bun
// Pulls one after the other against side by side, on a throwaway engine of its own (no VM, no names): the time, the
// daemon's peak phys_footprint, and its most threads. The registry is here too: three images of four layers each,
// about 150 MB compressed an image, sent at a fixed rate a connection, so that a run says the same on any network.
// A fourth address takes connections and never answers.
//
//   bun spikes/e0-containers/pullmem/side-by-side.ts DAEMON [MB_A_SECOND]
//
// Results of 25 Dec 2026: docs/port/containers/WEIGHT.md.
import { createHash } from "node:crypto";
import { mkdtempSync, rmSync, mkdirSync, existsSync } from "node:fs";
import { gzipSync } from "node:zlib";

const daemon = process.argv[2];
const rate = Number(process.argv[3] ?? 15) * 1e6;
if (!daemon || process.platform !== "darwin") {
  console.error("usage (macOS): side-by-side.ts DAEMON [MB_A_SECOND]");
  process.exit(2);
}
const digest = (b: Uint8Array) => "sha256:" + createHash("sha256").update(b).digest("hex");

/** A tar of files whose contents hardly compress: `files` of `size` bytes. */
function tar(name: string, files: number, size: number): Buffer {
  const parts: Buffer[] = [];
  for (let i = 0; i < files; i++) {
    const head = Buffer.alloc(512);
    head.write(`${name}/f${i}`, 0);
    head.write("0000644\0", 100);
    head.write("0000000\0", 108);
    head.write("0000000\0", 116);
    head.write(size.toString(8).padStart(11, "0") + "\0", 124);
    head.write("00000000000\0", 136);
    head.write("        ", 148);
    head.write("0", 156);
    head.write("ustar\0" + "00", 257);
    const sum = head.reduce((a, b) => a + b, 0);
    head.write(sum.toString(8).padStart(6, "0") + "\0 ", 148);
    const body = Buffer.alloc(Math.ceil(size / 512) * 512);
    crypto.getRandomValues(body.subarray(0, Math.min(size, 65536)));
    for (let at = 65536; at < size; at += 65536) body.copy(body, at, 0, Math.min(65536, size - at));
    body.writeUInt32LE(i, 0);
    parts.push(head, body);
  }
  parts.push(Buffer.alloc(1024));
  return Buffer.concat(parts);
}

const blobs = new Map<string, Buffer>();
const manifests = new Map<string, Buffer>();
for (const image of ["one", "two", "three"]) {
  const shapes: [number, number][] = [[1500, 60_000], [600, 50_000], [3000, 6_000], [40, 300_000]];
  const layers = shapes.map(([n, size], i) => {
    const plain = tar(`${image}-${i}`, n, size);
    return { diff: digest(plain), gz: gzipSync(plain, { level: 1 }) };
  });
  const config = Buffer.from(JSON.stringify({
    architecture: "arm64", os: "linux", config: { Cmd: ["/bin/true"] },
    rootfs: { type: "layers", diff_ids: layers.map((l) => l.diff) },
  }));
  blobs.set(digest(config), config);
  for (const l of layers) blobs.set(digest(l.gz), l.gz);
  const kind = "application/vnd.oci.image.";
  manifests.set(image, Buffer.from(JSON.stringify({
    schemaVersion: 2, mediaType: kind + "manifest.v1+json",
    config: { mediaType: kind + "config.v1+json", digest: digest(config), size: config.length },
    layers: layers.map((l) => ({ mediaType: kind + "layer.v1.tar+gzip", digest: digest(l.gz), size: l.gz.length })),
  })));
}
console.log(`three images, ${[...blobs.values()].reduce((a, b) => a + b.length, 0) / 1e6 | 0} MB in all, ${rate / 1e6} MB/s a connection`);

const registry = Bun.serve({
  port: 0, hostname: "127.0.0.1", idleTimeout: 0,
  fetch(request) {
    const [, , name, what, id] = new URL(request.url).pathname.split("/");
    if (what === "manifests") {
      const type = "application/vnd.oci.image.manifest.v1+json";
      return new Response(manifests.get(name!), { headers: { "Content-Type": type } });
    }
    const blob = blobs.get(id ?? "");
    if (!blob) return new Response("", { status: 404 });
    const began = performance.now();
    let at = 0;
    const body = new ReadableStream({
      type: "bytes",
      async pull(to) {
        const ahead = at / rate - (performance.now() - began) / 1000;
        if (ahead > 0) await Bun.sleep(ahead * 1000);
        to.enqueue(new Uint8Array(blob.subarray(at, at + 262144)));
        at += 262144;
        if (at >= blob.length) to.close();
      },
    });
    return new Response(body, { headers: { "Content-Length": String(blob.length) } });
  },
});
const silent = Bun.listen({ hostname: "127.0.0.1", port: 0, socket: { data() {} } });
const good = `127.0.0.1:${registry.port}`;

async function engine<T>(work: (docker: (...a: string[]) => Bun.Subprocess, pid: number) => Promise<T>): Promise<T> {
  const home = mkdtempSync("/tmp/dzc-side-");
  mkdirSync(`${home}/assets`);
  const run = Bun.spawn([daemon!, "--data", `${home}/data`, "--run", `${home}/run`, "--assets", `${home}/assets`,
    "--log", `${home}/log`, "--no-names", "--idle-exit-secs", "never"], { stdout: "ignore", stderr: "ignore" });
  const sock = `${home}/run/docker.sock`;
  try {
    for (let i = 0; i < 100 && !existsSync(sock); i++) await Bun.sleep(100);
    const env = { ...process.env, DOCKER_HOST: `unix://${sock}` };
    return await work((...a) => Bun.spawn(["docker", ...a], { env, stdout: "pipe", stderr: "pipe" }), run.pid);
  } finally {
    run.kill();
    await run.exited;
    rmSync(home, { recursive: true, force: true });
  }
}

async function measured(work: () => Promise<unknown>, pid: number) {
  let peak = 0, threads = 0, going = true;
  const sampling = (async () => {
    while (going) {
      const text = await new Response(Bun.spawn(["footprint", "-f", "bytes", "--noCategories", String(pid)], { stderr: "ignore" }).stdout).text();
      peak = Math.max(peak, Number(/Footprint: (\d+)/.exec(text)?.[1] ?? 0) / 1048576);
      const ps = await new Response(Bun.spawn(["ps", "-M", "-p", String(pid)], { stderr: "ignore" }).stdout).text();
      threads = Math.max(threads, ps.trim().split("\n").length - 1);
      await Bun.sleep(100);
    }
  })();
  const began = performance.now();
  await work();
  const secs = (performance.now() - began) / 1000;
  going = false;
  await sampling;
  return `${secs.toFixed(1)} s, peak ${peak.toFixed(1)} MB, at most ${threads} threads`;
}

async function pulled(p: Bun.Subprocess, want = 0) {
  const [code, err] = [await p.exited, await new Response(p.stderr as ReadableStream).text()];
  if (code !== want) throw new Error(`docker pull: ${code} ${err}`);
  return err.trim();
}
const names = ["one", "two", "three"].map((n) => `${good}/${n}:1`);
for (let round = 1; round <= 3; round++) {
  console.log(`one after the other: ${await engine((docker, pid) => measured(async () => {
    for (const n of names) await pulled(docker("pull", "-q", n));
  }, pid))}`);
  console.log(`side by side:        ${await engine((docker, pid) => measured(
    () => Promise.all(names.map((n) => pulled(docker("pull", "-q", n)))), pid))}`);
}
await engine(async (docker) => {
  const quiet = `127.0.0.1:${silent.port}/quiet:1`;
  const since = performance.now();
  const secs = (from = since) => ((performance.now() - from) / 1000).toFixed(1);
  const stuck = docker("pull", quiet);
  await Bun.sleep(1000);
  const from = performance.now();
  await pulled(docker("pull", "-q", names[0]!));
  console.log(`one good image beside a silent registry: ${secs(from)} s`);
  const left = docker("pull", quiet);
  await Bun.sleep(500);
  left.kill("SIGINT");
  await left.exited;
  console.log(`the silent one ended after ${await pulled(stuck, 1).then((e) => `${secs()} s: ${e}`)}`);
});
registry.stop(true);
silent.stop(true);
