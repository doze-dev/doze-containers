"""counters.py: the system's madvise reusable/reuse counters (sysctl vm.*) every 0.25 s around a balloon inflate to
128 MB (held HOLD s) and the let-go, beside the guest's balloon size as VZ shows it (nothing else in the guest is
asked). The deltas are system-wide: the idle rate is printed first to tell VZ's calls from everyone else's."""
import json, os, socket, subprocess, sys, time
RUN = os.environ["DOZE_CONTAINERS_RUN"]; HOLD = float(sys.argv[1]) if len(sys.argv) > 1 else 6
names = ["vm.reusable_success", "vm.reuse_success", "vm.reusable_pages_shared", "vm.reusable_failure", "vm.reuse_failure"]
def snap():
    out = subprocess.run(["sysctl", "-n", *names], capture_output=True, text=True).stdout.split()
    return [int(x) for x in out]
def admin(req):
    s = socket.socket(socket.AF_UNIX); s.connect(RUN + "/vmm.sock"); s.sendall((json.dumps(req) + "\n").encode())
    return json.loads(s.recv(65536))
def watch(tag, secs):
    prev, t0 = snap(), time.time()
    while time.time() - t0 < secs:
        time.sleep(0.25); now = snap()
        d = [b - a for a, b in zip(prev, now)]; prev = now
        print(f"{tag} {time.time() - t0:5.2f} s  reusable {d[0]:7}  reuse {d[1]:7}  shared {d[2]:5}  fail {d[3]}/{d[4]}  footprint {admin({'op': 'status'})['footprint_bytes'] >> 20} MB", flush=True)
print("names:", names)
watch("idle", 1.5)
admin({"op": "balloon", "target_mb": 128}); watch("inflate", HOLD)
admin({"op": "balloon"}); watch("let-go", 4)
