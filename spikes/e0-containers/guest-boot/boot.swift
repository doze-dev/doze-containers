// boot KERNEL INITRD MEM_MB "extra kernel command line" [rw:][SERIAL=]DISK...
//
// Boots a Linux guest on Virtualization.framework for doze-guest's tests, and stands where the engine will stand:
//
//   disks     each DISK is a virtio block device, in order (/dev/vda, /dev/vdb, ...), read-only unless it starts
//             with "rw:"; with SERIAL= it carries that serial number, which the agent finds it by.
//   console   one virtio console (hvc0): the kernel's messages and the agent's log, to this process's standard
//             error. It is not a channel.
//   vsock     the guest agent listens on two vsock ports. For each, this process listens on a Unix socket in the
//             directory $DOZE_SOCKETS: control.sock for port 10240 (the guest protocol) and streams.sock for
//             port 10241 (one connection per process's standard streams), and dial.sock for port 10242 (the
//             dial port of published ports, an agent that has it). A connection accepted on the Unix
//             socket becomes a new vsock connection to the guest's port, and bytes are copied both ways until
//             both directions have ended; the end of one direction is passed on as a half-close (shutdown of
//             the writing side), which is how the end of a process's standard input travels.
//
//   shares    directories of the Mac as virtio-fs devices, from $DOZE_SHARES; see "directories of the Mac" below.
//
//   rosetta   when Rosetta is installed on this Mac, its Linux translator as one more virtio-fs device, tag
//             "rosetta"; see "x86-64 images" below. `boot rosetta-status` prints whether it is and exits.
//
// It ends, and the VM with it, when its standard input closes (so a driver that dies leaves no VM behind).
// It prints "!listening" on standard output when the Unix sockets are bound and "!vm-start" at the moment the
// framework is asked to start the VM, and exits 0 when the guest powers off.
//
// What the real engine needs of this file is the vsock part and nothing else: connect(toPort:) per connection,
// passing bytes and half-closes through unchanged. The guest may not be listening yet when the first connection
// is asked for (it listens about 100 ms after start); here the dial is tried again every 2 ms for up to 15 s.
// An engine can do the same, or wait for the agent's "listening" line on the console.
import Foundation
import Virtualization

signal(SIGPIPE, SIG_IGN)
setvbuf(stdout, nil, _IOLBF, 0)
let a = CommandLine.arguments
func fail(_ text: String, _ code: Int32) -> Never {
    FileHandle.standardError.write("host: \(text)\n".data(using: .utf8)!)
    exit(code)
}
/// Whether this Mac can share Rosetta into a guest, in one word. Asking never installs anything and never
/// shows a prompt: only VZLinuxRosettaDirectoryShare.installRosetta does, and nothing here calls it.
func rosettaStatus() -> String {
    switch VZLinuxRosettaDirectoryShare.availability {
    case .installed: return "installed"
    case .notInstalled: return "not-installed"
    case .notSupported: return "not-supported"
    @unknown default: return "unknown"
    }
}
if a.count == 2 && a[1] == "rosetta-status" { print(rosettaStatus()); exit(0) }
guard a.count >= 5 else { fail("usage: boot KERNEL INITRD MEM_MB CMDLINE [rw:][SERIAL=]DISK...", 64) }

let cfg = VZVirtualMachineConfiguration()
cfg.platform = VZGenericPlatformConfiguration()
cfg.cpuCount = 2
cfg.memorySize = UInt64(a[3])! << 20
let loader = VZLinuxBootLoader(kernelURL: URL(fileURLWithPath: a[1]))
loader.initialRamdiskURL = URL(fileURLWithPath: a[2])
loader.commandLine = "console=hvc0 rdinit=/init quiet " + a[4]
cfg.bootLoader = loader

let console = VZVirtioConsoleDeviceSerialPortConfiguration()
console.attachment = VZFileHandleSerialPortAttachment(fileHandleForReading: nil, fileHandleForWriting: FileHandle.standardError)
cfg.serialPorts = [console]
cfg.entropyDevices = [VZVirtioEntropyDeviceConfiguration()]
cfg.socketDevices = [VZVirtioSocketDeviceConfiguration()]
// The VM's network: Virtualization.framework's NAT (vmnet's shared mode: a private subnet on the Mac, a DHCP
// server, and address translation to wherever the Mac can reach). DOZE_NO_NET=1 leaves it out.
if ProcessInfo.processInfo.environment["DOZE_NO_NET"] == nil {
    let network = VZVirtioNetworkDeviceConfiguration()
    network.attachment = VZNATNetworkDeviceAttachment()
    cfg.networkDevices = [network]
}
// ---- directories of the Mac, shared over virtio-fs (bind mounts from the host) -------------------------------
//
// DOZE_SHARES lists them, separated by ";":
//   TAG=PATH[:ro]        a device TAG that shows one directory (VZSingleDirectoryShare)
//   TAG/NAME=PATH[:ro]   a device TAG that shows several directories, each under its NAME
//   TAG/                 a device TAG that shows several directories and starts with none
// The framework has no way to add a file system DEVICE to a running VM, but a device's share can be replaced
// while the VM runs: a line "share TAG/NAME PATH rw|ro" or "unshare TAG/NAME" on the Unix socket
// $DOZE_SOCKETS/host.sock replaces the share of a several-directory device with one that has the directory
// more or less, and answers "ok" or "err WHY". That is how a directory is shared only when a container
// binds it.
var shareSets: [String: [String: VZSharedDirectory]] = [:]
func sharedDirectory(_ text: String) -> VZSharedDirectory {
    let readOnly = text.hasSuffix(":ro")
    let path = readOnly ? String(text.dropLast(3)) : text
    return VZSharedDirectory(url: URL(fileURLWithPath: path), readOnly: readOnly)
}
if let shares = ProcessInfo.processInfo.environment["DOZE_SHARES"] {
    var single: [(String, VZSharedDirectory)] = []
    for entry in shares.split(separator: ";").map(String.init) {
        let parts = entry.split(separator: "=", maxSplits: 1).map(String.init)
        let names = parts[0].split(separator: "/", maxSplits: 1, omittingEmptySubsequences: false).map(String.init)
        if names.count == 2 {
            var set = shareSets[names[0]] ?? [:]
            if parts.count == 2 && !names[1].isEmpty { set[names[1]] = sharedDirectory(parts[1]) }
            shareSets[names[0]] = set
        } else if parts.count == 2 {
            single.append((names[0], sharedDirectory(parts[1])))
        }
    }
    var devices: [VZVirtioFileSystemDeviceConfiguration] = []
    for (tag, directory) in single {
        let device = VZVirtioFileSystemDeviceConfiguration(tag: tag)
        device.share = VZSingleDirectoryShare(directory: directory)
        devices.append(device)
    }
    for (tag, set) in shareSets {
        let device = VZVirtioFileSystemDeviceConfiguration(tag: tag)
        device.share = VZMultipleDirectoryShare(directories: set)
        devices.append(device)
    }
    cfg.directorySharingDevices += devices
}

// ---- x86-64 images: Rosetta, shared over virtio-fs --------------------------------------------------------
//
// The share exists only when Rosetta is installed on the Mac (`softwareupdate --install-rosetta`, or the
// system's own prompt, which an engine may raise with VZLinuxRosettaDirectoryShare.installRosetta once the
// user has asked for an x86-64 image; a test never does). The guest agent mounts the tag, registers the
// translator with binfmt_misc and then lists `amd64` among its architectures; without the device it lists its
// own only. DOZE_NO_ROSETTA=1 leaves the device out.
// Image layers as files: $DOZE_LAYER_SHARE names a directory of converted layers (EROFS images), shared read-only
// under the tag "doze-layers". The agent mounts it at /layers, and a layer is then `{"kind":"file","path":
// "/layers/NAME"}`, mounted from its file: no disk per layer, and layers can be added while the VM runs.
if let layers = ProcessInfo.processInfo.environment["DOZE_LAYER_SHARE"] {
    let device = VZVirtioFileSystemDeviceConfiguration(tag: "doze-layers")
    device.share = VZSingleDirectoryShare(directory: VZSharedDirectory(url: URL(fileURLWithPath: layers), readOnly: true))
    cfg.directorySharingDevices += [device]
}
if ProcessInfo.processInfo.environment["DOZE_NO_ROSETTA"] == nil {
    if VZLinuxRosettaDirectoryShare.availability == .installed, let share = try? VZLinuxRosettaDirectoryShare() {
        let device = VZVirtioFileSystemDeviceConfiguration(tag: "rosetta")
        device.share = share
        cfg.directorySharingDevices += [device]
    } else {
        FileHandle.standardError.write("host: Rosetta is \(rosettaStatus()) on this Mac: the guest will run arm64 images only\n".data(using: .utf8)!)
    }
}

do {
    cfg.storageDevices = try a[5...].map { arg in
        let writable = arg.hasPrefix("rw:")
        let rest = writable ? String(arg.dropFirst(3)) : arg
        let parts = rest.split(separator: "=", maxSplits: 1).map(String.init)
        let path = parts.count == 2 ? parts[1] : rest
        // A writable disk is the data disk: its writes must be on the host's disk when the guest is told so
        // (fsync), and the host's cache may hold the rest.
        let attachment = writable
            ? try VZDiskImageStorageDeviceAttachment(url: URL(fileURLWithPath: path), readOnly: false, cachingMode: .cached, synchronizationMode: .fsync)
            : try VZDiskImageStorageDeviceAttachment(url: URL(fileURLWithPath: path), readOnly: true)
        let disk = VZVirtioBlockDeviceConfiguration(attachment: attachment)
        if parts.count == 2 { disk.blockDeviceIdentifier = parts[0] }
        return disk
    }
    try cfg.validate()
} catch { fail("configuration refused: \(error)", 1) }

final class Watch: NSObject, VZVirtualMachineDelegate {
    func guestDidStop(_ virtualMachine: VZVirtualMachine) { exit(0) }
    func virtualMachine(_ virtualMachine: VZVirtualMachine, didStopWithError error: Error) { fail("the guest stopped: \(error)", 3) }
}
let watch = Watch()
let vm = VZVirtualMachine(configuration: cfg)
vm.delegate = watch

// ---- vsock ports as Unix sockets -------------------------------------------------------------------------

/// With DOZE_BRIDGE_LOG=1: one line on standard error for each thing a bridge does to a descriptor (made, a
/// copy ended and why, the client seen gone, closed, and what each call returned), with the wall clock. It is
/// how a connection that stops is told from one that was closed by mistake.
let tracing = ProcessInfo.processInfo.environment["DOZE_BRIDGE_LOG"] != nil
func trace(_ text: @autoclosure () -> String) {
    guard tracing else { return }
    var now = timeval(); gettimeofday(&now, nil)
    let line = String(format: "bridge %02d:%02d:%02d.%03dZ ", (now.tv_sec % 86400) / 3600, (now.tv_sec % 3600) / 60, now.tv_sec % 60, Int(now.tv_usec) / 1000) + text() + "\n"
    FileHandle.standardError.write(line.data(using: .utf8)!)
}

/// Two remedies for one fault of the macOS kernel (seen on 27.0, build 26A428; `guest-boot/eof-wakeup.c` shows
/// it with no VM and nothing of ours): a `read` asleep on an AF_UNIX stream socket is sometimes not woken when
/// the other end calls `shutdown(SHUT_WR)` straight after writing. The end of the stream is there (the next
/// read returns 0 at once) but the sleeper is never told, and a connection whose last event that was hangs
/// for ever. It happened about once in 5,000 to 10,000 ends on a loaded machine; a second `shutdown` does not
/// wake the sleeper. Both sides of a bridge are such sockets: the client's Unix socket, and the framework's
/// descriptor for a vsock connection (a socket pair).
///
/// `wakeAfter`: the bridge's own reads never sleep longer than this without looking again, which is a
/// guarantee. `quietBefore`: the bridge passes the end of a stream on no sooner than this after the last
/// bytes it wrote, so that the reader at the other end has taken them and is asleep (not about to be) when the
/// end comes. That is not a guarantee (a reader slower than this can still miss it; 2 ms left 0 lost in
/// 80,000 where none lost 10 and 100 microseconds lost 1), and it adds up to 2 ms to the end of a stream that
/// ends with data. A reader that must never hang bounds its own sleeps, as this bridge does.
/// DOZE_BRIDGE_NO_REMEDY=1 leaves both out, to show the fault (`vmtest dial-soak` then stops within a few
/// hundred transfers on a loaded machine) or to time stream ends without the pause.
let wakeAfter = timeval(tv_sec: 0, tv_usec: 250_000)
let quietBefore: UInt64 = 2_000_000
let remedy = ProcessInfo.processInfo.environment["DOZE_BRIDGE_NO_REMEDY"] == nil

/// Copies `from` to `to` until `from` ends, then passes the end on: the writing side of `to` is shut down.
func copy(_ from: Int32, _ to: Int32) {
    var (total, why, wrote) = (0, "end of input", UInt64(0))
    var limit = wakeAfter
    if remedy { setsockopt(from, SOL_SOCKET, SO_RCVTIMEO, &limit, socklen_t(MemoryLayout<timeval>.size)) }
    defer {
        let since = clock_gettime_nsec_np(CLOCK_UPTIME_RAW) - wrote
        if remedy && since < quietBefore { usleep(useconds_t((quietBefore - since) / 1000)) }
        let e = errno; let r = shutdown(to, SHUT_WR)
        trace("copy \(from)->\(to) over after \(total) bytes: \(why); shutdown(\(to), WR) = \(r) errno \(r == 0 ? 0 : errno) (was \(e))")
    }
    let size = 256 * 1024
    let buffer = UnsafeMutableRawPointer.allocate(byteCount: size, alignment: 16)
    defer { buffer.deallocate() }
    outer: while true {
        let n = read(from, buffer, size)
        if n == 0 { break }
        if n < 0 { if errno == EINTR || errno == EAGAIN { continue }; why = "read failed, errno \(errno)"; break }
        var sent = 0
        while sent < n {
            let w = write(to, buffer + sent, n - sent)
            if w < 0 { if errno == EINTR { continue }; why = "write failed, errno \(errno)"; break outer }
            sent += w
        }
        total += n
        wrote = clock_gettime_nsec_np(CLOCK_UPTIME_RAW)
    }
}

final class Flag { var set = false; var gone = false }

/// After the client's bytes have ended: waits to see whether the client is gone altogether (its process
/// exited, or it closed the connection) and, if so, closes the guest's connection both ways, so that the agent
/// stops writing to it and keeps the output for whoever connects next. A client that only half-closed (the end
/// of standard input) stays, and this returns when the whole bridge is over.
func watchForGone(_ client: Int32, _ guest: Int32, _ over: Flag) {
    while !over.set {
        // macOS reports a hang-up only to a poll that asks for something, so this asks whether it may write
        // (it always may) and looks again 20 ms later.
        usleep(20_000)
        var state = pollfd(fd: client, events: Int16(POLLOUT), revents: 0)
        if poll(&state, 1, 0) > 0 && (state.revents & Int16(POLLHUP | POLLERR | POLLNVAL)) != 0 {
            // Shutting our end down ends the other copy's read; the bridge then closes the vsock connection,
            // which is what tells the guest (the framework does not pass on a mere shutdown of reading).
            over.gone = true
            let r = shutdown(guest, SHUT_RDWR)
            trace("watch: client \(client) gone (revents \(state.revents)); shutdown(\(guest), RDWR) = \(r) errno \(r == 0 ? 0 : errno)")
            return
        }
    }
}

/// Joins a Unix connection and a vsock connection until both directions have ended.
func bridge(_ client: Int32, _ connection: VZVirtioSocketConnection) {
    let guest = dup(connection.fileDescriptor)
    trace("bridge made: client \(client), vsock \(connection.fileDescriptor), its copy \(guest), guest port \(connection.destinationPort), host port \(connection.sourcePort)")
    let both = DispatchGroup()
    let over = Flag()
    both.enter()
    Thread.detachNewThread { copy(client, guest); both.leave(); watchForGone(client, guest, over) }
    both.enter()
    Thread.detachNewThread { copy(guest, client); both.leave() }
    both.notify(queue: .main) {
        over.set = true
        let end = {
            let fd = connection.fileDescriptor
            let (a, b) = (close(client), close(guest))
            connection.close()
            trace("bridge closed: close(\(client)) = \(a), close(\(guest)) = \(b), vsock \(fd) closed by the framework; client gone: \(over.gone)")
        }
        // A client that is gone: close at once, so the guest learns it. Otherwise the watcher may look at
        // `client` for up to 50 ms more, and the descriptors are closed after that.
        if over.gone { end() } else { DispatchQueue.main.asyncAfter(deadline: .now() + .milliseconds(120), execute: end) }
    }
}

/// Connects to the guest's port for one accepted Unix connection, trying again while the guest is not listening.
func dial(_ client: Int32, _ port: UInt32, until deadline: Date) {
    DispatchQueue.main.async {
        guard let device = vm.socketDevices.first as? VZVirtioSocketDevice else { close(client); return }
        device.connect(toPort: port) { result in
            switch result {
            case .success(let connection): bridge(client, connection)
            case .failure(let error):
                trace("connect to guest port \(port) for client \(client) failed: \(error)")
                if Date() < deadline {
                    DispatchQueue.main.asyncAfter(deadline: .now() + .milliseconds(2)) { dial(client, port, until: deadline) }
                } else { close(client) }
            }
        }
    }
}

/// Listens on a Unix socket and gives every connection its own vsock connection to `port`.
func expose(_ port: UInt32, at path: String) {
    unlink(path)
    let listener = socket(AF_UNIX, SOCK_STREAM, 0)
    var address = sockaddr_un()
    address.sun_family = sa_family_t(AF_UNIX)
    let capacity = MemoryLayout.size(ofValue: address.sun_path)
    guard path.utf8.count < capacity else { fail("socket path too long: \(path)", 64) }
    withUnsafeMutableBytes(of: &address.sun_path) { raw in
        raw.copyBytes(from: path.utf8)
    }
    let bound = withUnsafePointer(to: &address) {
        $0.withMemoryRebound(to: sockaddr.self, capacity: 1) { bind(listener, $0, socklen_t(MemoryLayout<sockaddr_un>.size)) }
    }
    guard bound == 0, listen(listener, 256) == 0 else { fail("cannot listen on \(path): \(String(cString: strerror(errno)))", 1) }
    Thread.detachNewThread {
        while true {
            let client = accept(listener, nil, nil)
            if client < 0 { continue }
            trace("accepted client \(client) for guest port \(port)")
            dial(client, port, until: Date().addingTimeInterval(15))
        }
    }
}


/// One line of host.sock: replaces the share of a several-directory virtio-fs device of the running VM.
func changeShare(_ words: [String]) -> String {
    guard words.count >= 2 else { return "err usage: share TAG/NAME PATH rw|ro, or unshare TAG/NAME" }
    let names = words[1].split(separator: "/", maxSplits: 1).map(String.init)
    guard names.count == 2, var set = shareSets[names[0]] else { return "err no several-directory device \(words[1])" }
    guard let device = vm.directorySharingDevices.compactMap({ $0 as? VZVirtioFileSystemDevice }).first(where: { $0.tag == names[0] })
    else { return "err no device \(names[0])" }
    if words[0] == "share", words.count == 4 {
        var isDirectory: ObjCBool = false
        guard FileManager.default.fileExists(atPath: words[2], isDirectory: &isDirectory), isDirectory.boolValue
        else { return "err not a directory: \(words[2])" }
        set[names[1]] = VZSharedDirectory(url: URL(fileURLWithPath: words[2]), readOnly: words[3] == "ro")
    } else if words[0] == "unshare" {
        set[names[1]] = nil
    } else { return "err usage: share TAG/NAME PATH rw|ro, or unshare TAG/NAME" }
    shareSets[names[0]] = set
    device.share = VZMultipleDirectoryShare(directories: set)
    return "ok"
}

/// Listens on a Unix socket for lines about shares; each line is answered with one line.
func hostControl(at path: String) {
    unlink(path)
    let listener = socket(AF_UNIX, SOCK_STREAM, 0)
    var address = sockaddr_un()
    address.sun_family = sa_family_t(AF_UNIX)
    withUnsafeMutableBytes(of: &address.sun_path) { raw in raw.copyBytes(from: path.utf8.prefix(raw.count - 1)) }
    let bound = withUnsafePointer(to: &address) {
        $0.withMemoryRebound(to: sockaddr.self, capacity: 1) { bind(listener, $0, socklen_t(MemoryLayout<sockaddr_un>.size)) }
    }
    guard bound == 0, listen(listener, 16) == 0 else { fail("cannot listen on \(path): \(String(cString: strerror(errno)))", 1) }
    Thread.detachNewThread {
        while true {
            let client = accept(listener, nil, nil)
            if client < 0 { continue }
            Thread.detachNewThread {
                let handle = FileHandle(fileDescriptor: client, closeOnDealloc: true)
                var pending = Data()
                while true {
                    let chunk = handle.availableData
                    if chunk.isEmpty { return }
                    pending.append(chunk)
                    while let end = pending.firstIndex(of: 10) {
                        let line = String(decoding: pending[pending.startIndex..<end], as: UTF8.self)
                        pending.removeSubrange(pending.startIndex...end)
                        // A path may hold spaces: the words are separated by tabs.
                        let words = line.split(separator: "\t").map(String.init)
                        let answer = DispatchQueue.main.sync { changeShare(words) }
                        handle.write((answer + "\n").data(using: .utf8)!)
                    }
                }
            }
        }
    }
}
if let sockets = ProcessInfo.processInfo.environment["DOZE_SOCKETS"] {
    expose(10240, at: sockets + "/control.sock")
    expose(10241, at: sockets + "/streams.sock")
    expose(10242, at: sockets + "/dial.sock")
    if !shareSets.isEmpty { hostControl(at: sockets + "/host.sock") }
}
// Whoever started this process holds its standard input; when that closes (the driver ended, cleanly or not),
// the VM goes with it. With DOZE_KEEP=1 the VM is left running instead.
if ProcessInfo.processInfo.environment["DOZE_KEEP"] == nil {
    Thread.detachNewThread {
        var byte: UInt8 = 0
        while read(0, &byte, 1) > 0 {}
        exit(0)
    }
}
print("!listening")
print("!vm-start")
vm.start { result in
    if case .failure(let error) = result { fail("start failed: \(error)", 1) }
}
let limit = Double(ProcessInfo.processInfo.environment["DOZE_BOOT_TIMEOUT"] ?? "900") ?? 900
DispatchQueue.main.asyncAfter(deadline: .now() + limit) { fail("TIMEOUT after \(Int(limit)) s", 2) }
RunLoop.main.run()
