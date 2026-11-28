"""withpty.py COMMAND...: runs COMMAND with a terminal of its own and prints what it wrote and its exit code.
script(1) and pty.spawn both need (or hang on) a terminal on their own standard input; this needs none."""
import os, pty, sys, select, time
pid, fd = pty.fork()
if pid == 0:
    os.execvp(sys.argv[1], sys.argv[1:])
out = b""
deadline = time.time() + 15
status = None
while time.time() < deadline:
    r, _, _ = select.select([fd], [], [], 0.1)
    if r:
        try:
            data = os.read(fd, 65536)
        except OSError:
            data = b""
        if not data:
            break
        out += data
    else:
        done, status = os.waitpid(pid, os.WNOHANG)
        if done:
            break
sys.stdout.buffer.write(out)
if status is None:
    try:
        _, status = os.waitpid(pid, os.WNOHANG)
    except ChildProcessError:
        status = 0
print("\n[exit %s after %.1fs]" % (os.waitstatus_to_exitcode(status) if status is not None else "?", 15 - (deadline - time.time())))
