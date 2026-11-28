#!/usr/bin/env python3
"""A tiny DNS server for one experiment: answers every A query with 127.0.0.1 (and an empty answer for other types).
Run it inside WSL 2 as root (port 53), then point a Windows name-resolution policy for ".doze" at 127.0.0.1 and see whether
Windows can resolve names served from inside WSL. See WINDOWS.md, step 7. Standard library only.  UNTESTED (written on macOS)."""
import socket, struct

s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
s.bind(("0.0.0.0", 53))
print("answering every A query with 127.0.0.1 on udp/53", flush=True)
while True:
    data, addr = s.recvfrom(512)
    if len(data) < 12:
        continue
    i = 12
    while i < len(data) and data[i] != 0:
        i += data[i] + 1
    qend = i + 5                        # the zero byte, QTYPE, QCLASS
    qtype = struct.unpack("!H", data[i + 1:i + 3])[0]
    head = data[:2] + b"\x81\x80" + data[4:6] + (b"\x00\x01" if qtype == 1 else b"\x00\x00") + b"\x00\x00\x00\x00"
    ans = b"\xc0\x0c\x00\x01\x00\x01\x00\x00\x00\x1e\x00\x04\x7f\x00\x00\x01" if qtype == 1 else b""
    s.sendto(head + data[12:qend] + ans, addr)
    print("query", data[12:qend][:60], "type", qtype, "from", addr, flush=True)
