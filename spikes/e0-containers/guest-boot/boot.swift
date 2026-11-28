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
//             port 10241 (one connection per process's standard streams). A connection accepted on the Unix
//             socket becomes a new vsock connection to the guest's port, and bytes are copied both ways until
//             both directions have ended; the end of one direction is passed on as a half-close (shutdown of
//             the writing side), which is how the end of a process's standard input travels.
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

/// Copies `from` to `to` until `from` ends, then passes the end on: the writing side of `to` is shut down.
func copy(_ from: Int32, _ to: Int32) {
    let size = 256 * 1024
    let buffer = UnsafeMutableRawPointer.allocate(byteCount: size, alignment: 16)
    defer { buffer.deallocate() }
    outer: while true {
        let n = read(from, buffer, size)
        if n == 0 { break }
        if n < 0 { if errno == EINTR { continue }; break }
        var sent = 0
        while sent < n {
            let w = write(to, buffer + sent, n - sent)
            if w < 0 { if errno == EINTR { continue }; break outer }
            sent += w
        }
    }
    shutdown(to, SHUT_WR)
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
            shutdown(guest, SHUT_RDWR)
            return
        }
    }
}

/// Joins a Unix connection and a vsock connection until both directions have ended.
func bridge(_ client: Int32, _ connection: VZVirtioSocketConnection) {
    let guest = dup(connection.fileDescriptor)
    let both = DispatchGroup()
    let over = Flag()
    both.enter()
    Thread.detachNewThread { copy(client, guest); both.leave(); watchForGone(client, guest, over) }
    both.enter()
    Thread.detachNewThread { copy(guest, client); both.leave() }
    both.notify(queue: .main) {
        over.set = true
        let end = { close(client); close(guest); connection.close() }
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
            case .failure:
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
            dial(client, port, until: Date().addingTimeInterval(15))
        }
    }
}

if let sockets = ProcessInfo.processInfo.environment["DOZE_SOCKETS"] {
    expose(10240, at: sockets + "/control.sock")
    expose(10241, at: sockets + "/streams.sock")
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
