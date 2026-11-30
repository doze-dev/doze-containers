"""detach.py: detach keys with the real CLI in a terminal: run -it, attach and exec -it, with the default
ctrl-p,ctrl-q and a custom sequence (ctrl-a,x). Each case: the CLI must end within 5 s of the keys, and the
container (or for exec, the container) must still be running."""
import os, pty, select, subprocess, time

IMG = "public.ecr.aws/docker/library/alpine:3.20"
sh = lambda *a: subprocess.run(list(a), capture_output=True, text=True)


def drive(argv, keys):
    pid, fd = pty.fork()
    if pid == 0:
        os.execvp(argv[0], argv)
    out = b""; t = time.time()
    def read(seconds):
        nonlocal out
        end = time.time() + seconds
        while time.time() < end:
            r, _, _ = select.select([fd], [], [], 0.1)
            if r:
                try: out += os.read(fd, 4096)
                except OSError: return
    read(1.5); os.write(fd, b"echo inside-$((40+2))\r"); read(1.0)
    os.write(fd, keys); t = time.time()
    while time.time() - t < 5:
        done, _ = os.waitpid(pid, os.WNOHANG)
        if done: return True, out, time.time() - t
        read(0.1)
    os.kill(pid, 9); os.waitpid(pid, 0); return False, out, 5.0


def running(name):
    return sh("docker", "inspect", "-f", "{{.State.Running}}", name).stdout.strip() == "true"


for label, flag, keys in (("default ctrl-p,ctrl-q", [], b"\x10\x11"), ("custom ctrl-a,x", ["--detach-keys", "ctrl-a,x"], b"\x01x")):
    n = "doze-engine-detach"
    sh("docker", "rm", "-f", n)
    ok, out, took = drive(["docker", "run", "-it", "--name", n, *flag, IMG, "sh"], keys)
    print(f"run -it, {label}: CLI ended {ok} in {took:.1f} s, container running {running(n)}, saw output {b'inside-42' in out}")
    ok, out, took = drive(["docker", "attach", *flag, n], keys)
    print(f"attach, {label}: CLI ended {ok} in {took:.1f} s, container running {running(n)}, saw output {b'inside-42' in out}")
    ok, out, took = drive(["docker", "exec", "-it", *flag, n, "sh"], keys)
    print(f"exec -it, {label}: CLI ended {ok} in {took:.1f} s, container running {running(n)}, saw output {b'inside-42' in out}")
    sh("docker", "rm", "-f", n)
