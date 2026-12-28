# Decisions

Choices in the code that look odd until you know the reason. The measurements were made on an Apple M5 Max with macOS
27 unless it says otherwise, so take the ratios seriously and the absolute numbers less so.

## An engine of our own

The aim is that nothing runs when nothing is used. The usual engines keep a daemon running, and often a process beside
each container, and have no idea of a container that is asleep. So the runtime, the image store and Docker's API are
written here, from the specifications. The price is that every difference from Docker is ours to find: the plans for
starting a container are tested against recorded cases of Docker's, and [the list of its
API](port/containers/COMPATIBILITY.md) is made from its own specification.

## Threads, and our own HTTP server

The daemon has a few long connections, a disk and some timers. Docker's API needs a connection handed over whole after
the request (`attach`, `exec`), which HTTP libraries make hard. With threads and a small server of our own it idles at
about 8 MB. Hundreds of clients at once would need more threads than an async server.

## A separate program holds the virtual machine

A virtual machine lives in the process that made it. If that were the daemon, it could not leave while the machine is
kept warm. It also lets a daemon be replaced or crash without ending the containers. `doze-vmm` is in Swift because the
framework is, and it is the only program with the right to make virtual machines.

## One socket for both protocols

launchd and systemd then hold one socket and start one program. The first byte tells the protocols apart.

## Layers are files on a share, not disks

The framework attaches disks only when a virtual machine starts, and images are pulled while it runs. A share needs no
attaching. Each layer is one EROFS file, mounted without a loop device, so nothing is unpacked file by file and layers
are shared between images. The price is disk space: a layer is there as downloaded and as converted.

We write EROFS and ext4 ourselves because the usual tools are C programs for Linux, which would have to be built and
shipped for macOS too. Both are compared with those tools: our ext4 disk is the same, byte for byte, as `mke2fs` 1.47.0
makes with the same options.

## Sleep is a shutdown

The framework can save a virtual machine to disk and restore it. A restored one held the guest's whole memory (about
2.1 GB, where a fresh start held 88 MB) and was slower to come back (264 to 301 ms against 183 to 227).

## A large virtual machine sleeps after a minute, a small one after thirty

Memory comes back to macOS only when macOS is short of it, or when the machine stops. So one that has grown by more than
128 MB is stopped soon. A small one costs about 100 MB to keep, and makes the next start take about 40 ms where a cold
one takes about 220.

## Memory grows by adding blocks

A high limit with a balloon to hold it down sounds simpler. But the kernel prepares for all the memory it might have: a
fresh machine with a limit of 16 GB took 381 MB before doing anything, against 93 MB with 2 GB, and the balloon cannot
give that back. So it starts with 2 GB and gets blocks of 128 MB when it needs them.

## The disk is made larger before each start

The framework reads a disk's size once. So before a start the file is set to twice what it holds, at least 128 GB, as far
as the Mac has room. That writes nothing, since the file is sparse. The file system inside grows while it runs.

## Nothing on the way to a wake is tried again

A hidden retry turns a broken wake into a slow one that nobody can explain. The exception is waiting for a program to
listen, because Linux has no way to announce it.

## The engine decides when a container is ready

`docker`, `dzc`, a connection and doze all need the same answer. An image's own health check is not used unless you ask,
because many have an interval of 30 seconds and every wake would wait for it.

## A container that shares a network sleeps with it

A sleeping container has no process, so it is on no network and nothing its neighbours do can reach it. Putting a proxy
at each address would let one sleep alone, and would put us in the middle of every connection between containers.

## The Mac answers names

For about 2.3 seconds after each start, the framework's DNS server answers nothing, and every first `docker run` would
wait for that. Asking macOS avoids it, and brings in names from a VPN.

## The virtual machine starts with its last address

The Mac's DHCP takes 0.13 to 0.26 seconds to answer, and a container starts sooner. Its first connection failed on every
start. So the machine keeps its hardware address, which makes the Mac give it the same IP address, and uses that until
the answer comes.

## A container reaches the Mac's loopback

A development server listens on `127.0.0.1` more often than not, and people expect `host.docker.internal` to reach it.
It means that any container can reach those servers ([Security](security.md#what-any-container-can-reach)).

## The first UDP packet is held

TCP waits by itself while a container wakes; a UDP packet would be lost. The agent keeps the first ones until the
program has a socket for that port.

## A flush is a real flush, except where losing it is harmless

On macOS a full flush takes about 4 ms and every program waits for it. What a container *is* gets one. What it is *doing*
does not: after a power cut nothing is running anyway.

Inside the virtual machine it is different. When a program in a container asks for its data to be on the disk (a
database at each commit), the helper asks macOS for a plain `fsync` of the disk's image. The Mac's drive then has the
data, in its own cache. A full flush each time (`F_FULLFSYNC`) would put it on the medium, and one Postgres client saved
221 times a second with that and 4,735 times without.

So what was saved survives the crash of a container, of the virtual machine, of the daemon and of doze. It may not
survive a power cut or a crash of macOS: the helper makes a full flush 500 ms after a write
(`vmm/imageflush.swift`), so about the last half second of saves can be lost. A full flush is also made before the helper
ends, before the Mac sleeps, and before freed blocks are given back to the Mac.

A drive may write what is in its cache in another order. In that half second a power cut can therefore do worse than lose
saves, though this is unlikely: a file, or a database's own files, may be left half-written, and a program that relies on
the order of its flushes cannot repair that. The guest's file system has checksums on its metadata and its journal, so
it recognises a half-written journal. Where the journal says a change is complete and its blocks do not match, the kernel
refuses to mount the disk, and the disk has to be repaired with `e2fsck` first. The helper asks for the writes to be put
in order 20 ms after each (`F_BARRIERFSYNC`), which makes the window smaller and does not close it. The setting
`full_flush` closes it, at the price above.

## BuildKit runs as it is

`docker build` depends on BuildKit's own protocol and language, which change often. Passing the calls to its own image
keeps up with that. It costs a pull of about 250 MB at the first build.

## No logins are kept

Docker's command has a place for them already. A second copy would be one more thing to protect.

## `dzc` is built for size

It is started for each command and then ends, so speed inside it does not show. Building it for size made it 28 %
smaller.

## `dzc` is its own helper for names

`.doze` names need two jobs of root's on a Mac and a rule for its resolver. The setup copies the running `dzc` to
`/Library/PrivilegedHelperTools` and starts it with a word that it answers before its own commands, as `doze` does. A helper
of its own would have been one more file to sign, and 0.9 MB more in all. The copy outlives an upgrade. A newer `dzc`
replaces it only when the helper itself has a newer version, and never one that an older doze put there: the two would
replace each other's in turn.
