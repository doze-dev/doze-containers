# doze-h2: notes

HTTP/2 for one job: the engine relays BuildKit's gRPC between a local docker CLI and a builder it runs
(`docker build` on a current CLI speaks `moby.buildkit.v1.Control` over `POST /grpc` and `POST /session`,
both upgraded to cleartext HTTP/2). A relay must end HTTP/2 on both sides, because one request in that
traffic has to be rewritten. The daemon has no async runtime (decision 0002), so the `h2` crate, which needs
tokio, is out: this is HTTP/2 and HPACK by hand, blocking, with no dependency.

The engine relays `docker build` through it (`doze-containers/src/build/kit`).

## What is in it

| Module | What |
|---|---|
| `frame` | The 9-byte head; each frame type read with RFC 9113's size and stream rules (`parse`); the writers of the frames this crate sends (`frame::write`) |
| `hpack` | A whole decoder (static and dynamic tables, Huffman, size updates), and an encoder that keeps no table |
| `endpoint` | One end of a connection, client or server, as a state machine with no I/O: bytes in, events out, bytes to write asked for |
| `io` | An endpoint over a byte stream with the caller's threads: one reads, one writes, any sends |
| `relay` | Two connections joined stream for stream; a `Tap` is handed the whole gRPC messages of the streams it wants (a slow answer on a thread of its own, and every call answered UNAVAILABLE when the server could not be had) |
| `grpc` | A stream's DATA as whole gRPC messages, and protocol buffers read and written field by field with no schema |

**No I/O in the core.** `Endpoint::receive` takes bytes in any cut and queues events and answers;
`Endpoint::write` appends what may be written now. Every rule is then tested, and fuzzed, without a socket
or a thread.

**The encoder keeps no table.** A field the static table holds whole is its index; any other is a literal
"without indexing", never Huffman-coded. A block costs a few bytes more than it could, and no block depends
on another, so blocks are written in any order and the encoder cannot fall out of step with the peer. When
the peer sends SETTINGS_HEADER_TABLE_SIZE, the next block begins by setting our table to 0 (RFC 7541, 4.2).

**Flow control.**

- Sending: `send_data` never waits. DATA is queued per stream and `write` hands it out within the stream's
  window, the connection's window and the peer's frame size, a frame per stream in turn.
- Receiving: the connection's window is given back as DATA arrives, so a stream nobody reads never stops
  the others. A stream's window is given back only when the caller says the bytes went on
  (`Endpoint::release`), told to the peer once half a window has gathered.
- What a peer can make an endpoint hold is therefore one stream window (1 MiB by default) per open stream,
  and a server allows 256 streams. A relay releases a stream's bytes when the other connection's writer
  has written them: a slow reader slows its own stream's sender and nothing else.

**Threads** (`io`): nobody holds the connection's lock across a read or a write, and a reading thread never
waits for a window. A relay is then four threads (two readers, two writers) with no order in which they can
wait for each other.

## What it does not do

- **TLS, ALPN, the HTTP/1.1 `Upgrade` exchange.** The caller hands over a connection that already speaks
  HTTP/2 (the engine's HTTP server answers the `101` itself).
- **Server push.** A client says ENABLE_PUSH 0; a PUSH_PROMISE ends the connection.
- **Priorities.** PRIORITY frames and the priority fields of HEADERS are read for their size and dropped
  (RFC 9113 deprecates them).
- **Raising the frame size.** It never announces SETTINGS_MAX_FRAME_SIZE, so it is sent frames of at most
  16,384 bytes, and a larger one is FRAME_SIZE_ERROR. It honours the peer's larger setting when sending.
- **Checking what headers mean.** Pseudo-headers, their order, upper-case names, `content-length` against
  the body: fields are bytes here and go to the other peer as they came, and that peer judges them.
- **Telling a finished stream from a reset one.** A frame for a stream that was open once is ignored,
  whether the stream ended or was reset; RFC 9113 makes HEADERS or DATA on a stream that ended normally a
  STREAM_CLOSED error. A frame for a stream nobody ever opened ends the connection, as the RFC says.
- **Settings timeouts, pings of its own, graceful shutdown in two GOAWAYs.** It answers PINGs and sends one
  GOAWAY.
- **Counting resets.** A peer that opens and resets streams as fast as it can (CVE-2023-44487) is bounded
  only by the stream limit and by the cap on answers owed (1 MiB unwritten ends the connection with
  ENHANCE_YOUR_CALM). The peer is the user's own docker CLI on a local socket.

## Checked by

| What | Where |
|---|---|
| RFC 7541, Appendix C: all 16 examples decode to the RFC's header lists and leave the table at the RFC's sizes; C.1's integers; the Huffman table is a complete prefix code and every byte goes round | `tests/rfc7541.rs`, `hpack/int.rs`, `hpack/huffman.rs` |
| RFC 9113, section 6: each frame type's size, stream and padding rules; what the writers write reads back | `tests/frames.rs` |
| RFC 9113's connection rules against a server and a client: the preface, the first frame, stream numbers, idle and closed streams, header blocks that are cut, settings ranges, window overflow, DATA over a window, PING, push, GOAWAY | `tests/rules.rs` |
| Two endpoints back to back: bodies far over the windows, a stalled stream beside a live one, turns, trailers, resets, the stream limit; any cut of the bytes gives the same events; any bytes at all are survived | `tests/endpoint.rs` |
| Sockets and threads: 24 MiB each way at once on four streams through the relay example | `tests/io.rs` |
| Fuzzing: `fuzz_frame`, `fuzz_hpack` (with a round trip through our encoder), `fuzz_endpoint` (both roles, any cut, answering as it goes), `fuzz_grpc` (messages in any cut, protocol buffers read and written back) | `fuzz/` |
| **Real peers, both ways**: buildkitd (grpc-go's server) behind the relay example; buildctl and buildx's remote driver (grpc-go's clients) in front of it | `spikes/e0-containers/buildkit/h2-peers.sh` |

The Huffman table, the static table and Appendix C's examples (`tests/common/rfc7541_examples.rs`) were cut
from the RFC's text by a script, not typed.

### Measured (7 Dec 2026)

- `h2-peers.sh` in a Lima VM (Ubuntu 24.04, arm64, kernel 6.8; the engine on the host, BuildKit from
  `moby/buildkit:buildx-stable-1`, docker CLI 29.1.3 with buildx 0.30.1): 16 of 16. A build with a 1,500 MB
  context and a 1,500 MB local output crossed the relay in 16 s, both checksums right, and the relay's
  memory peaked at 5 MB.
- Fuzzing on an M5 Max: 40 s and then 7 minutes a target, no failure (the counts are in the pull request).
- Size: the relay example against the same program copying bytes blindly, release profile, macOS arm64:
  +44 KB of `__text`, +50 KB on disk. With the BuildKit relay (7 Dec) the daemon grew +181,024 B on macOS arm64
  (+166,080 B of `__text`) and +196,640 B on Linux arm64, both under their lines (`docs/port/containers/WEIGHT.md`).

### Not checked

- The docker CLI's buildx on macOS (0.39.1) as the client: the socket of `h2-peers.sh` is in a Linux VM.
  It is the client of the engine's own `/grpc` once that is served.
- A peer other than grpc-go (the only peers the engine will have).
- An x86_64 host.
