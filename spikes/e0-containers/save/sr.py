#!/usr/bin/env python3
"""sr.py: save/restore of the engine's helper (vmm.swift) alone, no daemon.

  sr.py RUN DATA ASSETS N [--balloon MB] [--hold-control]

Boots a VM cold, waits for the agent's greeting on the control socket, waits 5 s, optionally balloons, saves,
then N times: restore, the agent's greeting, footprint now and 5 s later, save again. Prints one line per step.
Every VM start or restore is at least 10 s after the one before (the machine's rule).
"""
import json, os, socket, subprocess, sys, time

run, data, assets, n = sys.argv[1], sys.argv[2], sys.argv[3], int(sys.argv[4])
balloon = int(sys.argv[sys.argv.index("--balloon") + 1]) if "--balloon" in sys.argv else 0
hold = "--hold-control" in sys.argv
state = os.path.join(data, "vm", "state.vzsave")
last_start = [0.0]


def admin(op, timeout=130):
    s = socket.socket(socket.AF_UNIX)
    s.settimeout(timeout)
    s.connect(os.path.join(run, "vmm.sock"))
    s.sendall((json.dumps(op) + "\n").encode())
    buf = b""
    while not buf.endswith(b"\n"):
        b = s.recv(65536)
        if not b:
            break
        buf += b
    s.close()
    return json.loads(buf)


def spawn(restore):
    gap = time.time() - last_start[0]
    if gap < 10:
        time.sleep(10 - gap)
    last_start[0] = time.time()
    args = [os.path.join(assets, "doze-vmm"), "--run", run, "--kernel", os.path.join(assets, "Image"),
            "--initrd", os.path.join(assets, "initramfs.cpio"), "--data", os.path.join(data, "vm", "data.img"),
            "--layers", os.path.join(data, "layers"), "--memory", "2048", "--cpus", "4",
            "--identity", os.path.join(data, "vm", "identity.json")]
    if restore:
        args += ["--restore", state]
    t0 = time.monotonic()
    p = subprocess.Popen(args, stdout=subprocess.PIPE, stderr=open(os.path.join(run, "vmm.log"), "a"),
                         start_new_session=True)
    assert p.stdout.readline().strip() == b"!listening"
    # the agent's greeting through the control socket
    while True:
        try:
            c = socket.socket(socket.AF_UNIX)
            c.settimeout(20)
            c.connect(os.path.join(run, "agent-control.sock"))
            line = b""
            while not line.endswith(b"\n"):
                b = c.recv(65536)
                if not b:
                    raise OSError("eof")
                line += b
            break
        except OSError:
            c.close()
            time.sleep(0.002)
    took = (time.monotonic() - t0) * 1000
    if not hold:
        c.close()
    return p, took, c


def footprint():
    st = admin({"op": "status"})
    return st["vm_footprint_bytes"] >> 20, st["vm_resident_bytes"] >> 20, st.get("boot")


os.makedirs(run, exist_ok=True)
if os.path.exists(state):
    os.unlink(state)
p, took, c = spawn(False)
print(f"cold boot to greeting {took:.0f} ms", flush=True)
time.sleep(5)
print("cold, +5 s: footprint/resident MB, boot", footprint(), flush=True)
for i in range(n):
    if balloon:
        admin({"op": "balloon", "target_mb": balloon})
        time.sleep(4)
        print(f"  balloon {balloon}: footprint/resident", footprint(), flush=True)
    t0 = time.monotonic()
    a = admin({"op": "save", "path": state})
    wall = (time.monotonic() - t0) * 1000
    p.wait(timeout=30)
    size = os.path.getsize(state) if os.path.exists(state) else -1
    print(f"save {i}: {a} wall {wall:.0f} ms, file {size >> 20} MiB, helper exit {p.returncode}", flush=True)
    if not a.get("ok"):
        sys.exit(1)
    if hold:
        c.close()
    p, took, c = spawn(True)
    fp = footprint()
    print(f"restore {i}: to greeting {took:.0f} ms; footprint/resident/boot {fp}", flush=True)
    time.sleep(5)
    print(f"  +5 s: {footprint()}", flush=True)
    if "--balloon-after" in sys.argv:
        admin({"op": "balloon", "target_mb": 128})
        time.sleep(6)
        print(f"  balloon 128 after restore, +6 s: {footprint()}", flush=True)
        admin({"op": "balloon", "target_mb": 2048})
        time.sleep(2)
        print(f"  balloon let go, +2 s: {footprint()}", flush=True)
if "--watch" in sys.argv:
    for t in range(int(sys.argv[sys.argv.index("--watch") + 1]) // 15):
        time.sleep(15)
        print(f"  +{15 * (t + 1) + 5} s after the last restore: {footprint()}", flush=True)
admin({"op": "stop", "grace_ms": 3000})
p.wait(timeout=20)
print("stopped", p.returncode)
