# doze-session: notes

One byte stream between the engine and the agent in its VM: a process's standard streams, an archive, a connection to a
published port. It is carried in frames on a vsock connection that the next session uses again. Both sides use this
crate: the engine in `framed.rs` and `engine/ports/session.rs`, the agent in `session.rs` and `portsession.rs`.

## Why there is a window

Until 26 December 2026 a side wrote what it had and the connection held it back. That stopped the whole VM.

Virtualization.framework gives the VM one vsock device with one serial queue. For each piece the guest sends, that queue
writes it into the host's Unix socket with a blocking `writev`. The socket holds 8 KiB unread. When the engine stopped
reading one stream, because its client did not read, the queue stood in `writev`; no other connection of the VM moved, and
a virtual processor that rang the device waited with it.

Measured on macOS 27.0 with alpine: beside `docker exec box cat /dev/zero` whose client did not read, every other exec
hung until that client read or left. `sample` of the framework's process showed the queue
`com.apple.virtualization.virtio.vsock-device:0` in `writev` for every sample, and a processor waiting for that queue.
Two unread clients of a published port did the same (the first goes over TCP, the second over vsock).

So neither side sends more than the other has said it has room for, and the engine always reads what it allowed.

## The wire

The opening line (a stream's hello, a port's `PortDial`) has two fields more: `"window"`, what the engine may send before
the agent says it took some, and `"first"`, the same for the agent. The engine asks only an agent that names the feature
`session-window`; without the fields the session is the plain frames of before. An engine and an agent of different
versions therefore work together, without the protection.

Then, each way, words of 4 bytes, big-endian:

| Word | Meaning |
|---|---|
| 1 to 1 MiB | a frame of that many bytes follows |
| 0 | the end of this direction |
| top bit set, and a number | "I took that many more of your bytes", frame headers counted |
| top bit set, and 0 | "I have read your end and say nothing more": the last word of a session |

The last word is there because a "took" word may cross the other side's end. Without it one could be left on the
connection for the next session. A side says it only if at least a quarter of its first window came to it (headers
counted); below that it never says "took" either. Both sides count the same bytes, so both know. A short request has no
word but its frames and ends.

A port's agent writes one byte before its first word: its answer to the line.

## The sizes

- `WINDOW`, 256 KiB: what the engine holds in memory for a client that does not read, and no more.
- `FIRST`, 4 KiB: what the agent may send at first. It fits in the 8 KiB socket, so a short stream needs nobody to read it
  ahead. After 1 KiB the engine gives the rest of the window, and from then on it must always read: a thread reads ahead
  (`Framed::read_ahead`). For a published port that thread starts only when the client's socket is full, for until then
  the relay itself always reads.

The word itself must not stop that reading. While the engine's writer has the socket full, a reader that waits to say
"took" reads nothing, the VM's queue waits for it, and the writer waits for the queue: eight clients that sent and read
20 MB each stopped the VM. So a reader with no thread beside it says the word only if that need not wait
(`Framed::tell_at_once`), and otherwise has the thread started first. The agent's reader may wait: the engine always
reads, so the agent's writer gets on.

A session whose server ended first is closed after a second if the server has not read all of the upload by then. Nothing
is lost: what was sent is in the VM already (500 uploads of 100 to 700 KB to a server that slept for 8 s, 26 December).

A side says "took" after a quarter of the window. A writer with no room reads the connection itself if nobody else does,
so a side with one thread that reads and writes in turn (an archive) cannot wait for itself.

## A client that has gone

An upload into a program that does not read waits for room, and nobody reads the client meanwhile. So the wait looks at the
client every 5 seconds (`Framed::room`, `engine/ports/gone.rs`). A client that closed and one that only ended its sending
send the same end. macOS tells them apart about 58 s later, when it drops the connection of the one that closed; and not
at all while that one's system still holds bytes for us, so we make room for those in our socket. Not covered: a client
that leaves after the program has ended its answer but not read the upload, and the agent's older `dial` road.

## The Mac's network memory

All sockets of a Mac share one pool of network buffers (`netstat -m`). 600 clients of a published port, each with 5 MB it
had not read, used it up on 26 December 2026: every network of the Mac, vmnet's too, then stalled for 30 to 100 seconds.
The windows do not prevent that. They bound what a stream holds in the engine and the VM; those bytes were in the clients'
own TCP connections, and on the road by the VM's address in vmnet's. That road is taken without a budget when no dial
connection comes in time, which is now a second and not 100 ms: a crowd is what makes them late.

## Tests

`tests/window.rs` counts the bytes on the way beside a reader that stopped, sends back far more than the window, and runs
sessions one after another through every cut. `fuzz/` feeds a session any bytes. Against a real engine:
`spikes/e0-containers/engine/unread-stream.ts`.

## Not covered

The connections a container opens to the Mac's own loopback (vsock port 10244, `hostloop.swift` and the agent's
`linux/net/hostloop.rs`) and the UDP roads do not use sessions and have no window.
