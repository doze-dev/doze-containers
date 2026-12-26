"""pin.py FILE [--touch S]: keeps FILE in the page cache until killed: maps it read-only and mlocks the mapping, or
with --touch reads one byte of each page every S seconds instead. A causal test for the after-idle launch penalty
(an experiment), not a proposal: it holds the whole file in memory."""
import ctypes, mmap, os, sys, time

path = os.path.realpath(sys.argv[1]); size = os.path.getsize(path)
f = open(path, "rb"); m = mmap.mmap(f.fileno(), size, prot=mmap.PROT_READ)
page = os.sysconf("SC_PAGE_SIZE")

if "--touch" in sys.argv:
    every = float(sys.argv[sys.argv.index("--touch") + 1])
    print(f"touching {size} bytes of {path} every {every} s", flush=True)
    while True:
        sum(m[off] for off in range(0, size, page))
        time.sleep(every)


class PyBuffer(ctypes.Structure):
    _fields_ = [("buf", ctypes.c_void_p), ("obj", ctypes.py_object), ("len", ctypes.c_ssize_t),
                ("itemsize", ctypes.c_ssize_t), ("readonly", ctypes.c_int), ("ndim", ctypes.c_int),
                ("format", ctypes.c_char_p), ("shape", ctypes.c_void_p), ("strides", ctypes.c_void_p),
                ("suboffsets", ctypes.c_void_p), ("internal", ctypes.c_void_p)]


# a read-only mmap cannot be handed to ctypes as a writable buffer, so its address comes from the buffer protocol
ctypes.pythonapi.PyObject_GetBuffer.argtypes = [ctypes.py_object, ctypes.c_void_p, ctypes.c_int]
b = PyBuffer()
if ctypes.pythonapi.PyObject_GetBuffer(m, ctypes.byref(b), 0) != 0:
    raise SystemExit("no buffer")
libc = ctypes.CDLL(None, use_errno=True)
if libc.mlock(ctypes.c_void_p(b.buf), ctypes.c_size_t(size)) != 0:
    raise SystemExit(f"mlock: errno {ctypes.get_errno()}")
print(f"pinned {size} bytes of {path}", flush=True)
while True:
    time.sleep(3600)
