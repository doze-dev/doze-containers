// The kernel's own counters for one process (proc_pid_rusage, RUSAGE_INFO_V6), read without root for processes of
// the same user. Every figure is cumulative since the process started except the two sizes, so a measurement is
// two readings and their difference:
//   cpu_ns         user + system time (nanoseconds)
//   idle_wakeups   package idle exits the process caused (what `top`'s IDLEW counts)
//   intr_wakeups   interrupt wakeups (timers and device interrupts that woke one of its threads)
//   energy_nj      energy the kernel charged to the process (nanojoules; what Activity Monitor's Energy Impact uses)
//   footprint      phys_footprint now (bytes): what Activity Monitor calls Memory, compressed pages included
//   resident       resident size now (bytes)
// `bun rusage.ts PID...` prints one line of JSON per PID; a PID that has gone is null.
import { dlopen, FFIType, ptr } from "bun:ffi";

const lib = dlopen("/usr/lib/libSystem.B.dylib", {
  proc_pid_rusage: { args: [FFIType.i32, FFIType.i32, FFIType.ptr], returns: FFIType.i32 },
  mach_timebase_info: { args: [FFIType.ptr], returns: FFIType.i32 },
});

const tb = new Uint32Array(2);
lib.symbols.mach_timebase_info(ptr(tb));
const numer = BigInt(tb[0] ?? 1);
const denom = BigInt(tb[1] ?? 1);

const RUSAGE_INFO_V6 = 6;
const at = { user: 16, system: 24, idle: 32, intr: 40, resident: 64, footprint: 72, energy: 336 };

export type Usage = {
  pid: number;
  cpu_ns: number;
  idle_wakeups: number;
  intr_wakeups: number;
  energy_nj: number;
  footprint: number;
  resident: number;
};

export function rusage(pid: number): Usage | null {
  const buf = new BigUint64Array(64);
  if (lib.symbols.proc_pid_rusage(pid, RUSAGE_INFO_V6, ptr(buf)) !== 0) return null;
  const v = (off: number) => buf[off / 8] ?? 0n;
  return {
    pid,
    cpu_ns: Number(((v(at.user) + v(at.system)) * numer) / denom),
    idle_wakeups: Number(v(at.idle)),
    intr_wakeups: Number(v(at.intr)),
    energy_nj: Number(v(at.energy)),
    footprint: Number(v(at.footprint)),
    resident: Number(v(at.resident)),
  };
}

if (import.meta.main) {
  for (const arg of process.argv.slice(2)) console.log(JSON.stringify(rusage(Number(arg))));
}
