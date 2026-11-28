// spike KERNEL INITRD MEM_MB SHARE_DIR [rw:][SERIAL=]DISK...
//
// The layer-delivery spike's VM (LAYERS.md): boot.swift's machine plus the four ways of giving a running guest a
// new layer image.
//   (a) SHARE_DIR is a virtio-fs share, tag "host".
//   (b) vsock port 7001: every connection is served as an NBD device over the file $NBD_FILE (transmission phase
//       only: the guest hands the socket to the kernel with NBD_SET_SOCK).
//   (c) an XHCI controller; "usb PATH" on the command port hot-attaches PATH as a read-only USB mass-storage device.
//   (d) "pool SRC OFFSET" on the command port copies SRC into $POOL (a disk attached at boot) at OFFSET.
// The command port is vsock 7000: one line in, one line out. "fp" answers this process's physical footprint.
import Foundation
import Virtualization

// The VM's memory is in an XPC service process, found by asking which process is "responsible" for it. A process
// started from a shell inherits its responsible process from the terminal, so this one first executes itself again
// as its own responsible process; after that the VM's XPC service is the one whose responsible process is this pid.
if getenv("DOZE_DISCLAIMED") == nil, let path = Bundle.main.executablePath {
    setenv("DOZE_DISCLAIMED", "1", 1)
    var attr: posix_spawnattr_t? = nil
    posix_spawnattr_init(&attr)
    posix_spawnattr_setflags(&attr, Int16(POSIX_SPAWN_SETEXEC))
    typealias Disclaim = @convention(c) (UnsafeMutablePointer<posix_spawnattr_t?>, Int32) -> Int32
    if let symbol = dlsym(UnsafeMutableRawPointer(bitPattern: -2), "responsibility_spawnattrs_setdisclaim") {
        _ = unsafeBitCast(symbol, to: Disclaim.self)(&attr, 1)
    }
    let arguments: [UnsafeMutablePointer<CChar>?] = CommandLine.arguments.map { strdup($0) } + [nil]
    posix_spawn(nil, path, nil, &attr, arguments, environ)
}
signal(SIGPIPE, SIG_IGN)
setvbuf(stdout, nil, _IOLBF, 0)
let a = CommandLine.arguments
func fail(_ text: String, _ code: Int32) -> Never {
    FileHandle.standardError.write("host: \(text)\n".data(using: .utf8)!)
    exit(code)
}
guard a.count >= 5 else { fail("usage: spike KERNEL INITRD MEM_MB SHARE_DIR [DISK...]", 64) }
let env = ProcessInfo.processInfo.environment

let cfg = VZVirtualMachineConfiguration()
cfg.platform = VZGenericPlatformConfiguration()
cfg.cpuCount = 2
cfg.memorySize = UInt64(a[3])! << 20
let loader = VZLinuxBootLoader(kernelURL: URL(fileURLWithPath: a[1]))
loader.initialRamdiskURL = URL(fileURLWithPath: a[2])
loader.commandLine = "console=hvc0 rdinit=/init quiet"
cfg.bootLoader = loader
let console = VZVirtioConsoleDeviceSerialPortConfiguration()
console.attachment = VZFileHandleSerialPortAttachment(fileHandleForReading: nil, fileHandleForWriting: FileHandle.standardError)
cfg.serialPorts = [console]
cfg.entropyDevices = [VZVirtioEntropyDeviceConfiguration()]
cfg.socketDevices = [VZVirtioSocketDeviceConfiguration()]
let share = VZVirtioFileSystemDeviceConfiguration(tag: "host")
share.share = VZSingleDirectoryShare(directory: VZSharedDirectory(url: URL(fileURLWithPath: a[4]), readOnly: false))
cfg.directorySharingDevices = [share]
if env["NO_USB"] == nil { cfg.usbControllers = [VZXHCIControllerConfiguration()] }
do {
    cfg.storageDevices = try a[5...].map { arg in
        let writable = arg.hasPrefix("rw:")
        let rest = writable ? String(arg.dropFirst(3)) : arg
        let parts = rest.split(separator: "=", maxSplits: 1).map(String.init)
        let path = parts.count == 2 ? parts[1] : rest
        let attachment = try VZDiskImageStorageDeviceAttachment(url: URL(fileURLWithPath: path), readOnly: !writable, cachingMode: env["UNCACHED"] != nil ? .uncached : .cached, synchronizationMode: .fsync)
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

/// The process that holds the guest's memory: Virtualization.framework runs each VM in an XPC service
/// (com.apple.Virtualization.VirtualMachine) whose parent is launchd; the one this process is responsible for is ours.
typealias Responsible = @convention(c) (pid_t) -> pid_t
let responsible: Responsible? = dlsym(UnsafeMutableRawPointer(bitPattern: -2), "responsibility_get_pid_responsible_for_pid").map { unsafeBitCast($0, to: Responsible.self) }
func vmPid() -> pid_t? {
    var pids = [pid_t](repeating: 0, count: 8192)
    let n = proc_listallpids(&pids, Int32(pids.count * MemoryLayout<pid_t>.size))
    for pid in pids.prefix(Int(max(n, 0))) where pid > 1 {
        var name = [CChar](repeating: 0, count: 256)
        proc_name(pid, &name, 256)
        if String(cString: name).hasPrefix("com.apple.Virtualization"), responsible?(pid) == getpid() { return pid }
    }
    return nil
}
func footprintOf(_ pid: pid_t) -> UInt64 {
    var info = rusage_info_v4()
    let ok = withUnsafeMutablePointer(to: &info) {
        $0.withMemoryRebound(to: rusage_info_t?.self, capacity: 1) { proc_pid_rusage(pid, RUSAGE_INFO_V4, $0) }
    }
    return ok == 0 ? info.ri_phys_footprint : 0
}
func footprint() -> UInt64 { footprintOf(getpid()) + (vmPid().map(footprintOf) ?? 0) }
func readFully(_ fd: Int32, _ p: UnsafeMutableRawPointer, _ n: Int) -> Bool {
    var got = 0
    while got < n { let r = read(fd, p + got, n - got); if r <= 0 { if r < 0 && errno == EINTR { continue }; return false }; got += r }
    return true
}
func writeFully(_ fd: Int32, _ p: UnsafeRawPointer, _ n: Int) -> Bool {
    var put = 0
    while put < n { let r = write(fd, p + put, n - put); if r < 0 { if errno == EINTR { continue }; return false }; put += r }
    return true
}

/// The NBD transmission phase over one connection, read-only, from `file`.
var nbdConnections: [Int32] = []
func serveNBD(_ fd: Int32, _ path: String) {
    let file = open(path, O_RDONLY)
    let cap = 4 << 20
    let buf = UnsafeMutableRawPointer.allocate(byteCount: cap, alignment: 4096)
    var head = [UInt8](repeating: 0, count: 28)
    while readFully(fd, &head, 28) {
        let type = UInt16(head[6]) << 8 | UInt16(head[7])
        var offset: UInt64 = 0; for i in 16..<24 { offset = offset << 8 | UInt64(head[i]) }
        var length: UInt32 = 0; for i in 24..<28 { length = length << 8 | UInt32(head[i]) }
        if type == 2 { break }
        var reply = [UInt8](repeating: 0, count: 16)
        reply[0] = 0x67; reply[1] = 0x44; reply[2] = 0x66; reply[3] = 0x98
        for i in 0..<8 { reply[8 + i] = head[8 + i] }
        if type != 0 { reply[7] = 1; _ = writeFully(fd, reply, 16); continue }
        guard writeFully(fd, reply, 16) else { break }
        var left = Int(length); var at = off_t(offset)
        while left > 0 {
            let n = pread(file, buf, min(left, cap), at)
            if n <= 0 { memset(buf, 0, min(left, cap)); _ = writeFully(fd, buf, min(left, cap)); left -= min(left, cap); continue }
            guard writeFully(fd, buf, n) else { return }
            left -= n; at += off_t(n)
        }
    }
    close(file); close(fd)
}

var usbDevices: [VZUSBMassStorageDevice] = []
func command(_ line: String, _ done: @escaping (String) -> Void) {
    let words = line.split(separator: " ").map(String.init)
    switch words.first ?? "" {
    case "fp": done("\(footprint())")
    case "usb":
        DispatchQueue.main.async {
            do {
                let attachment = try VZDiskImageStorageDeviceAttachment(url: URL(fileURLWithPath: words[1]), readOnly: true)
                let device = VZUSBMassStorageDevice(configuration: VZUSBMassStorageDeviceConfiguration(attachment: attachment))
                usbDevices.append(device)
                guard let controller = vm.usbControllers.first else { done("no controller"); return }
                controller.attach(device: device) { error in done(error.map { "error \($0)" } ?? "ok") }
            } catch { done("error \(error)") }
        }
    case "pool":
        let started = Date()
        let src = open(words[1], O_RDONLY), dst = open(env["POOL"] ?? "", O_WRONLY)
        guard src >= 0, dst >= 0 else { done("error open"); return }
        let cap = 4 << 20
        let buf = UnsafeMutableRawPointer.allocate(byteCount: cap, alignment: 4096)
        var at = off_t(UInt64(words[2])!)
        while true { let n = read(src, buf, cap); if n <= 0 { break }; _ = pwrite(dst, buf, n, at); at += off_t(n) }
        if env["POOL_FSYNC"] != nil { fsync(dst) }
        close(src); close(dst); buf.deallocate()
        done("ok \(Int(Date().timeIntervalSince(started) * 1000)) ms")
    case "cp":
        // A new file in the share while the guest runs, written under another name and renamed, as the engine does.
        let started = Date()
        do {
            try? FileManager.default.removeItem(atPath: words[2])
            try FileManager.default.copyItem(atPath: words[1], toPath: words[2] + ".tmp")
            try FileManager.default.moveItem(atPath: words[2] + ".tmp", toPath: words[2])
            done("ok \(Int(Date().timeIntervalSince(started) * 1000)) ms")
        } catch { done("error \(error)") }
    case "rm":
        done((try? FileManager.default.removeItem(atPath: words[1])) != nil ? "ok" : "error")
    case "nbd-drop":
        for fd in nbdConnections { shutdown(fd, SHUT_RDWR) }
        done("ok")
    default: done("unknown")
    }
}

final class Port: NSObject, VZVirtioSocketListenerDelegate {
    let handle: (VZVirtioSocketConnection) -> Void
    init(_ handle: @escaping (VZVirtioSocketConnection) -> Void) { self.handle = handle }
    func listener(_ listener: VZVirtioSocketListener, shouldAcceptNewConnection connection: VZVirtioSocketConnection, from socketDevice: VZVirtioSocketDevice) -> Bool {
        handle(connection); return true
    }
}
var kept: [Any] = []
func listen(_ port: UInt32, _ handle: @escaping (VZVirtioSocketConnection) -> Void) {
    let delegate = Port(handle), listener = VZVirtioSocketListener()
    listener.delegate = delegate
    kept.append(delegate); kept.append(listener)
    (vm.socketDevices.first as! VZVirtioSocketDevice).setSocketListener(listener, forPort: port)
}
listen(7000) { connection in
    kept.append(connection)
    let fd = connection.fileDescriptor
    Thread.detachNewThread {
        var bytes = [UInt8](repeating: 0, count: 1024)
        let n = read(fd, &bytes, 1024)
        guard n > 0 else { return }
        let line = String(decoding: bytes[0..<n], as: UTF8.self).trimmingCharacters(in: .whitespacesAndNewlines)
        command(line) { answer in let out = Array((answer + "\n").utf8); _ = writeFully(fd, out, out.count); connection.close() }
    }
}
listen(7001) { connection in
    kept.append(connection)
    let fd = connection.fileDescriptor
    nbdConnections.append(fd)
    Thread.detachNewThread { serveNBD(fd, env["NBD_FILE"] ?? "") }
}
vm.start { result in
    if case .failure(let error) = result { fail("start failed: \(error)", 1) }
}
DispatchQueue.main.asyncAfter(deadline: .now() + 600) { fail("TIMEOUT", 2) }
RunLoop.main.run()
