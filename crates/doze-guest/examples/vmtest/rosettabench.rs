//! `vmtest rosetta-bench` and `vmtest rosetta-runtimes`: what x86-64 through Rosetta costs against arm64 in the
//! same VM, and whether the runtimes that compile their own machine code (node, a JVM, .NET) work under it.
//! Both are skipped when Rosetta is not installed. Images: `guest-boot/fetch-image.py`.

use std::time::{Duration, Instant};

use doze_runspec::ContainerRequest;

use crate::rosetta::{fetched, indent, load, needed, skipped};
use crate::scenarios::Tally;
use crate::{Image, Vm, command, shell};

const RUNS: usize = 3;

fn ms(d: Duration) -> String {
    format!("{:.1}", d.as_secs_f64() * 1000.0)
}

/// One container to its end: (start sent to first byte of output, start sent to exit, what it printed).
fn once(
    vm: &mut Vm,
    name: &str,
    image: &Image,
    request: &ContainerRequest,
) -> (Duration, Duration, String) {
    vm.prepare(name, image);
    let spec = vm.spec(name, image, request);
    let asked = Instant::now();
    let stdio = vm.start(name, spec).unwrap();
    let exit = vm.client.wait_exit(&stdio).unwrap();
    let whole = asked.elapsed();
    let out = vm.client.stdout(&stdio);
    assert_eq!(exit.code, 0, "{name}: {out} {}", vm.client.stderr(&stdio));
    let first = vm.client.output[&stdio.0]
        .first_byte
        .unwrap()
        .duration_since(asked);
    vm.release(name);
    (first, whole, out.trim().to_owned())
}

/// The same request `RUNS` times on each architecture, turn about, so that a change in the machine's load
/// falls on both. `pick` chooses what to report from one run.
fn both(
    vm: &mut Vm,
    what: &str,
    pair: (&Image, &Image),
    request: &ContainerRequest,
    pick: fn(&(Duration, Duration, String)) -> String,
) {
    let (mut arm, mut x86) = (Vec::new(), Vec::new());
    for n in 0..RUNS {
        arm.push(pick(&once(vm, &format!("ba{n}"), pair.0, request)));
        x86.push(pick(&once(vm, &format!("bx{n}"), pair.1, request)));
    }
    println!(
        "{what}\n    arm64 native:        {} ms\n    x86-64 through Rosetta: {} ms   (load {})",
        arm.join(", "),
        x86.join(", "),
        load()
    );
}

const FIB: &str = "const t = process.hrtime.bigint(); function fib(n) { return n < 2 ? n : fib(n - 1) + fib(n - 2) } const r = fib(35); console.log(r === 9227465 ? Number((process.hrtime.bigint() - t) / 1000000n) : 'WRONG')";
const SHA: &str = "const c = require('crypto'); const b = Buffer.alloc(1 << 20, 7); const t = process.hrtime.bigint(); const h = c.createHash('sha256'); for (let i = 0; i < 512; i++) h.update(b); const d = h.digest('hex'); console.log(d.startsWith('3735e30b') ? Number((process.hrtime.bigint() - t) / 1000000n) : 'WRONG ' + d)";
const LOOP: &str = "i=0; while [ $i -lt 1000000 ]; do i=$((i+1)); done; echo $i";

pub(crate) fn bench(native: &[Image]) {
    if skipped() {
        return;
    }
    let [alpine_arm, node_arm, _] = native else {
        panic!()
    };
    let (alpine, node) = (
        needed("alpine-3.20-amd64", "xa"),
        needed("node-22-slim-amd64", "xn"),
    );
    println!("load average at the start: {}", load());
    let mut vm = Vm::boot(&[&alpine, &node, alpine_arm, node_arm], 2048);
    println!("ready {:?} after VM start", vm.ready_after());
    let first = once(&mut vm, "first", &alpine, &command(&["echo", "hi"]));
    println!(
        "the first x86-64 program after boot (alpine `echo hi`), start to first output: {} ms",
        ms(first.0)
    );
    let first_byte = |run: &(Duration, Duration, String)| ms(run.0);
    let whole = |run: &(Duration, Duration, String)| ms(run.1);
    let printed = |run: &(Duration, Duration, String)| run.2.clone();
    both(
        &mut vm,
        "start to first output, alpine `echo hi`",
        (alpine_arm, &alpine),
        &command(&["echo", "hi"]),
        first_byte,
    );
    both(
        &mut vm,
        "start to first output, node `console.log(1)` through the entrypoint",
        (node_arm, &node),
        &command(&["node", "-e", "console.log(1)"]),
        first_byte,
    );
    both(
        &mut vm,
        "busybox sh, a loop of 1,000,000 (start to exit)",
        (alpine_arm, &alpine),
        &shell(LOOP),
        whole,
    );
    both(
        &mut vm,
        "node, fib(35) in JavaScript (its own clock, after start-up)",
        (node_arm, &node),
        &command(&["node", "-e", FIB]),
        printed,
    );
    both(
        &mut vm,
        "node, sha256 of 512 MiB (OpenSSL's machine code; its own clock)",
        (node_arm, &node),
        &command(&["node", "-e", SHA]),
        printed,
    );
    vm.shutdown();
    println!("load average at the end: {}", load());
}

/// A program that leans on everything V8 compiles: optimised numeric code, a de-optimisation, a regular
/// expression, WebAssembly, a worker thread, a typed array sort. It prints results only, so the two
/// architectures must print the same text.
const NODE_JIT: &str = r"
const { Worker, isMainThread, parentPort } = require('worker_threads');
function hot(n) { let s = 0; for (let i = 0; i < n; i++) s = (s + i * i) % 1000003; return s }
if (!isMainThread) { parentPort.postMessage(hot(3e7)); return }
const out = [hot(5e7)];
function poly(o) { return o.x + 1 } for (let i = 0; i < 1e6; i++) poly({ x: i }); out.push(poly({ y: 1, x: 'deopt' }));
out.push('a1b22c333'.repeat(20000).match(/\d+/g).length);
const wasm = new Uint8Array([0,97,115,109,1,0,0,0,1,7,1,96,2,127,127,1,127,3,2,1,0,7,7,1,3,97,100,100,0,0,10,9,1,7,0,32,0,32,1,106,11]);
out.push(new WebAssembly.Instance(new WebAssembly.Module(wasm)).exports.add(40, 2));
const a = new Float64Array(2e6); for (let i = 0; i < a.length; i++) a[i] = Math.sin(i) * 1e6; a.sort(); out.push(a[0].toFixed(3), a[a.length - 1].toFixed(3));
out.push(JSON.stringify(JSON.parse(JSON.stringify({ a: [1, 2, { b: 'c' }] }))));
new Worker(__filename).on('message', m => { out.push(m); console.log(out.join(' | ')) });
";

const JAVA: &str = r#"cat > /tmp/B.java <<'J'
public class B {
    static long work(int n) { long s = 0; for (int i = 2; i < n; i++) { boolean p = true; for (int j = 2; (long) j * j <= i; j++) if (i % j == 0) { p = false; break; } if (p) s += i; } return s; }
    public static void main(String[] a) throws Exception {
        long t = System.nanoTime(); long r = 0; for (int k = 0; k < 5; k++) r = work(3_000_000);
        java.security.MessageDigest d = java.security.MessageDigest.getInstance("SHA-256"); byte[] b = new byte[1 << 20]; for (int i = 0; i < 256; i++) d.update(b);
        System.out.println("result=" + r + " sha=" + String.format("%02x", d.digest()[0]) + " arch=" + System.getProperty("os.arch") + " vm=" + System.getProperty("java.vm.name") + " ms=" + (System.nanoTime() - t) / 1_000_000);
    }
}
J
java -version 2>&1 | head -1
java -XX:+PrintFlagsFinal -version 2>/dev/null | grep -E ' (UseAVX|UseSSE|UseSHA|UseAES) ' | tr -s ' ' | tr '\n' ';'; echo
java /tmp/B.java 2>&1"#;

const DOTNET: &str = r#"export HOME=/tmp DOTNET_CLI_TELEMETRY_OPTOUT=1 DOTNET_NOLOGO=1 DOTNET_SKIP_FIRST_TIME_EXPERIENCE=1 NUGET_XMLDOC_MODE=skip
dotnet --version 2>&1
mkdir /tmp/app && cd /tmp/app
cat > app.csproj <<'P'
<Project Sdk="Microsoft.NET.Sdk"><PropertyGroup><OutputType>Exe</OutputType><TargetFramework>net8.0</TargetFramework><NuGetAudit>false</NuGetAudit></PropertyGroup></Project>
P
cat > Program.cs <<'C'
using System; using System.Diagnostics; using System.Runtime.InteropServices; using System.Runtime.Intrinsics.X86; using System.Security.Cryptography;
var t = Stopwatch.StartNew(); long r = 0;
for (int k = 0; k < 5; k++) { long s = 0; for (int i = 2; i < 3_000_000; i++) { bool p = true; for (int j = 2; (long)j * j <= i; j++) if (i % j == 0) { p = false; break; } if (p) s += i; } r = s; }
var h = SHA256.HashData(new byte[64 << 20]);
Console.WriteLine($"result={r} sha={h[0]:x2} arch={RuntimeInformation.ProcessArchitecture} avx={Avx.IsSupported} avx2={Avx2.IsSupported} sse42={Sse42.IsSupported} ms={t.ElapsedMilliseconds}");
C
dotnet build -c Release -o /tmp/out --nologo -v q 2>&1 | tail -4
dotnet /tmp/out/app.dll 2>&1"#;

/// One runtime on both architectures (the arm64 image only when it has been fetched): what each printed.
fn runtime(
    what: &str,
    x86: &'static str,
    arm: &'static str,
    script: &str,
    t: &mut Tally,
    good: fn(&str) -> bool,
) {
    let Some(x86_image) = fetched(x86, "xr") else {
        println!("{what}: SKIPPED, no image {x86} (guest-boot/fetch-image.py)");
        return;
    };
    let arm_image = fetched(arm, "ar");
    let images: Vec<&Image> = std::iter::once(&x86_image).chain(&arm_image).collect();
    let mut vm = Vm::boot(&images, 4096);
    vm.client.patience = Duration::from_secs(900);
    println!("{what} (load {})", load());
    let began = Instant::now();
    let (exit, out, err) = vm.run("rx", &x86_image, &shell(script));
    println!(
        "    x86-64 through Rosetta, exit {} after {:?}:\n{}",
        exit.code,
        began.elapsed(),
        indent(&(out.clone() + &err))
    );
    t.check(
        &format!("{what} works under Rosetta"),
        exit.code == 0 && good(&out),
        (&out, &err),
    );
    if let Some(arm_image) = &arm_image {
        let began = Instant::now();
        let (exit, out, err) = vm.run("ra", arm_image, &shell(script));
        println!(
            "    arm64 native, exit {} after {:?}:\n{}",
            exit.code,
            began.elapsed(),
            indent(&(out + &err))
        );
    }
    vm.shutdown();
}

pub(crate) fn runtimes(native: &[Image]) {
    if skipped() {
        return;
    }
    let [_, node_arm, _] = native else { panic!() };
    let node = needed("node-22-slim-amd64", "xn");
    let mut t = Tally::new();
    println!("load average at the start: {}", load());
    let mut vm = Vm::boot(&[&node, node_arm], 2048);
    let script = format!("cat > /tmp/j.js <<'J'\n{NODE_JIT}\nJ\nnode /tmp/j.js");
    let (exit, on_x86, err) = vm.run("jx", &node, &shell(&script));
    let (_, on_arm, _) = vm.run("ja", node_arm, &shell(&script));
    println!(
        "node, V8's compilers (optimised code, a de-optimisation, regexp, WebAssembly, a worker, a sort)\n    x86-64: {}    arm64:  {}",
        on_x86, on_arm
    );
    t.check(
        "node's compiled code gives the same results under Rosetta as natively",
        exit.code == 0 && !on_x86.is_empty() && on_x86 == on_arm,
        (&on_x86, &err),
    );
    vm.shutdown();
    runtime(
        "a JVM (eclipse-temurin 21 JDK: javac in memory, then C1 and C2)",
        "temurin-21-jdk-amd64",
        "temurin-21-jdk-arm64",
        JAVA,
        &mut t,
        |out| out.contains("result=312471072265") && out.contains("arch=amd64"),
    );
    runtime(
        ".NET 8 SDK (msbuild, Roslyn, then RyuJIT)",
        "dotnet-8-amd64",
        "dotnet-8-arm64",
        DOTNET,
        &mut t,
        |out| out.contains("result=312471072265") && out.contains("arch=X64"),
    );
    println!("load average at the end: {}", load());
    t.finish();
}
