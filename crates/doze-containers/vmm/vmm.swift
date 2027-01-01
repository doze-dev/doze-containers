// doze-vmm: the process that owns one Virtualization.framework VM for the Doze Containers engine.
//
//   doze-vmm --run DIR --kernel IMAGE --initrd CPIO --data DISK --layers DIR [--memory MB] [--boot-memory MB]
//            [--cpus N] [--boot-cpus N] [--no-net] [--uplink ADDRESS/PREFIX,ROUTER] [--flush full]
//
// One process per VM. The engine daemon starts it and may then exit: this process and the VM stay, and the next
// daemon finds them by the sockets in DIR.
//
//   DIR/vmm.lock            held (flock) for as long as this process lives: one helper per run directory
//   DIR/vmm.sock            the admin channel: one JSON line in, one JSON line out, per connection
//                             {"op":"status"}            -> {"ok":true,"state":"running","pid":N,"vm_pid":N,
//                                                           "footprint_bytes":N,"started_ms":N,"deadline_ms":N|null,
//                                                           "vm_footprint_bytes":N,"vm_resident_bytes":N,"pressure":N}
//                             {"op":"stop","grace_ms":N} -> {"ok":true}  asks the agent to shut down (its own
//                                                           connection to the control port), stops the VM hard
//                                                           after the grace, then exits
//                             {"op":"balloon","target_mb":N} -> {"ok":true}  asks the guest's balloon for all memory
//                                                           above N MB back (a kernel with the driver obeys)
//                             {"op":"binds","dirs":{name:path},"gone":[name]} -> {"ok":true,"keeps":true}  what the
//                                                           bind device shows, all of it; `gone`, those whose
//                                                           folder is not there any more (bindfolders.swift).
//                                                           `keeps`: they do not keep the others out
//                             {"op":"deadline","at_ms":N|null} -> {"ok":true,"stopping":B}  stop as above at that
//                                                           time unless told otherwise: how a daemon that exits
//                                                           leaves a warm VM to sleep on time with nobody watching;
//                                                           `stopping` says a deadline had fired already
//                             {"op":"heartbeat","every_ms":N,"request":"stream"|"connect"|"none"} -> no answer:
//                                                           how often and how the VM is kept out of macOS's
//                                                           deeper idle (below), for the measurements
//                             {"op":"flush-failed"} -> {"ok":true,"why":"..."}  answered once a full flush of
//                                                           the data disk has failed, and not before
//   DIR/vsock.sock          vsock connections handed over whole: a client writes "PORT COUNT\n" lines; for each
//                           of the COUNT connections to the guest's PORT it reads `k` and the connection's
//                           number (8 bytes, big-endian) with its descriptor (SCM_RIGHTS), or `x` alone (it
//                           failed); "c NUMBER\n" says it is done with one. Nothing of this process stays on the
//                           path of the bytes. The daemon's control connection (port 10240) and every
//                           connection to the agent's dial port (10242: processes' streams, published ports)
//                           come this way
//   DIR/console.log         the kernel's messages and the agent's log
//
// Three vsock ports the guest connects to, and this process serves itself: 10243, the VM's names asked of the Mac's
// resolver (dns.swift), 10244, containers' connections to the Mac's loopback (hostloop.swift), and 10245, a full flush of
// the data disk before a trim (imageflush.swift). None is a socket on the Mac. One more port this process connects to by itself: 10241, the
// agent's stream port, for the heartbeat (a stream hello the agent refuses and closes).
//
// --memory is the VM's ceiling; with --boot-memory under it the kernel is started with that much (`mem=`) and the
// agent adds the rest as containers need it. --cpus is clamped to what the framework allows; with
// --boot-cpus under it the kernel brings up that many (`maxcpus=`) and the agent the rest while containers wait for one.
//
// The VM: our kernel and the agent as its initramfs; DISK read-write with the serial `doze-data`; the directory
// --layers as a read-only virtio-fs share with the tag `doze-layers`;
// a NAT network device unless --no-net; a vsock device.
//
// Exit codes: 0 the guest powered off or was stopped; 1 it could not start; 3 the guest died; 64 usage;
// 75 another helper holds this run directory.
import Foundation
import Virtualization

// The VM's memory lives in an XPC service process, which is found by asking which process is "responsible" for
// it. A process started from a shell or a daemon inherits its responsible process, so this one executes itself
// again as its own; after that the VM's service is the one whose responsible process is this pid.
if getenv("DOZE_VMM_DISCLAIMED") == nil, let path = Bundle.main.executablePath {
    setenv("DOZE_VMM_DISCLAIMED", "1", 1)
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
func log(_ text: String) { FileHandle.standardError.write("vmm: \(text)\n".data(using: .utf8)!) }
func fail(_ text: String, _ code: Int32) -> Never { log(text); cleanup(); exit(code) }
func nowMs() -> UInt64 { UInt64(Date().timeIntervalSince1970 * 1000) }

var options: [String: String] = [:]
var flags = Set<String>()
do {
    var i = 1
    let a = CommandLine.arguments
    while i < a.count {
        if a[i] == "--no-net" { flags.insert(a[i]); i += 1 } else if i + 1 < a.count { options[a[i]] = a[i + 1]; i += 2 } else { i += 1 }
    }
}
guard let run = options["--run"], let kernel = options["--kernel"], let initrd = options["--initrd"],
      let data = options["--data"], let layers = options["--layers"] else {
    FileHandle.standardError.write("usage: doze-vmm --run DIR --kernel IMAGE --initrd CPIO --data DISK --layers DIR [--memory MB] [--boot-memory MB] [--cpus N] [--boot-cpus N] [--no-net] [--uplink ADDRESS/PREFIX,ROUTER] [--flush full]\n".data(using: .utf8)!)
    exit(64)
}
let sockets = ["vmm.sock", "vsock.sock"].map { run + "/" + $0 }
var owner = false
/// The data disk's flushes, once there is a disk.
var imageFlush: ImageFlush? = nil
/// Before every end of this process that it can still act on: what the guest wrote goes to the medium.
func cleanup() {
    imageFlush?.last()
    if owner { for path in sockets { unlink(path) } }
}

// One helper per run directory. The lock dies with the process, so a crashed helper leaves nothing to clear but
// its sockets, which the next one unlinks once it holds the lock.
let lock = open(run + "/vmm.lock", O_CREAT | O_RDWR, 0o600)
guard lock >= 0, flock(lock, LOCK_EX | LOCK_NB) == 0 else { fail("another helper holds \(run)", 75) }
owner = true
_ = "\(getpid())\n".withCString { pwrite(lock, $0, strlen($0), 0) }

/// `--flush full`: every flush of the guest is an F_FULLFSYNC (the engine's setting `full_flush`).
let guestFlushes = guestFlush(options["--flush"])
let cfg = VZVirtualMachineConfiguration()
cfg.platform = VZGenericPlatformConfiguration()
cfg.cpuCount = max(1, min(Int(options["--cpus"] ?? "") ?? 2, VZVirtualMachineConfiguration.maximumAllowedCPUCount))
cfg.memorySize = UInt64(options["--memory"] ?? "") .map { $0 << 20 } ?? (2048 << 20)
// The memory the kernel starts with: all of it unless told less (a kernel without the memory `probe` file keeps to it).
let bootMemory = UInt64(options["--boot-memory"] ?? "").map { $0 << 20 }.flatMap { $0 < cfg.memorySize ? $0 : nil }
let loader = VZLinuxBootLoader(kernelURL: URL(fileURLWithPath: kernel))
loader.initialRamdiskURL = URL(fileURLWithPath: initrd)
// DOZE_VMM_CMDLINE_EXTRA: kernel options added for an experiment (spikes/e0-containers/engine/cold.py).
let cmdlineExtra = ProcessInfo.processInfo.environment["DOZE_VMM_CMDLINE_EXTRA"].map { " " + $0 } ?? ""
// One Ethernet address for this data disk's VM, boot after boot (kept beside the disk): the Mac's DHCP server then
// gives the same IP address every time (a new random Ethernet address each boot got a new IP address each boot).
let macPath = (data as NSString).deletingLastPathComponent + "/mac"
var vmMAC = VZMACAddress.randomLocallyAdministered()
var macIsNew = true
if let kept = try? String(contentsOfFile: macPath, encoding: .utf8),
   let mac = VZMACAddress(string: kept.trimmingCharacters(in: .whitespacesAndNewlines)) {
    vmMAC = mac
    macIsNew = false
} else if !flags.contains("--no-net") {
    try? vmMAC.string.write(toFile: macPath, atomically: true, encoding: .utf8)
}
// --uplink ADDRESS/PREFIX,ROUTER: the last boot's lease, put on the VM's interface before DHCP answers (the agent's
// uplink/hint.rs). Only digits, dots, a slash and a comma are passed on, and nothing with a new Ethernet address:
// the lease named was another address's, and a hint DHCP then replaces cuts the connections made under it.
var uplinkHint = ""
if !macIsNew, let h = options["--uplink"], h.count <= 40, h.allSatisfy({ "0123456789./,".contains($0) }) {
    uplinkHint = " doze.uplink=" + h
}
let memLimit = bootMemory.map { " mem=\($0 >> 20)M" } ?? ""
// The CPUs the kernel brings up: all of them unless told fewer.
let cpuLimit = Int(options["--boot-cpus"] ?? "").flatMap { $0 >= 1 && $0 < cfg.cpuCount ? " maxcpus=\($0)" : nil } ?? ""
// swiotlb=noforce: the VM's virtio devices address all of memory, so the kernel's bounce buffer is never used and
// need not be set up (kernel booted to agent ready 186 -> 175 ms median of 10, cold run 304 -> 271 ms, load ~3).
loader.commandLine = "console=hvc0 rdinit=/init quiet swiotlb=noforce" + uplinkHint + memLimit + cpuLimit + cmdlineExtra
cfg.bootLoader = loader
let consoleLog = open(run + "/console.log", O_CREAT | O_WRONLY | O_TRUNC, 0o600)
let console = VZVirtioConsoleDeviceSerialPortConfiguration()
console.attachment = VZFileHandleSerialPortAttachment(fileHandleForReading: nil, fileHandleForWriting: FileHandle(fileDescriptor: consoleLog))
cfg.serialPorts = [console]
cfg.entropyDevices = [VZVirtioEntropyDeviceConfiguration()]
cfg.socketDevices = [VZVirtioSocketDeviceConfiguration()]
// A balloon: the one way to give back to macOS the pages a guest has touched and then freed (admin op `balloon`).
// A guest kernel without the driver ignores the device.
cfg.memoryBalloonDevices = [VZVirtioTraditionalMemoryBalloonDeviceConfiguration()]
if !flags.contains("--no-net") {
    let network = VZVirtioNetworkDeviceConfiguration()
    network.attachment = VZNATNetworkDeviceAttachment()
    network.macAddress = vmMAC
    cfg.networkDevices = [network]
}
let share = VZVirtioFileSystemDeviceConfiguration(tag: "doze-layers")
share.share = VZSingleDirectoryShare(directory: VZSharedDirectory(url: URL(fileURLWithPath: layers), readOnly: true))
// Bind mounts from the Mac: one device that shows the directories containers bind, and starts with none. Its share
// is replaced while the VM runs (admin op `binds`); the framework has no call to add a device to a running VM.
let binds = VZVirtioFileSystemDeviceConfiguration(tag: "doze-binds")
binds.share = VZMultipleDirectoryShare(directories: [:])
/// What the bind device shows now, by name in the device: the path and the object the framework knows it by; every
/// path it was ever shown; and how many requests for a set there were. Read and written on the main queue only.
var bindsShown: [String: (path: String, directory: VZSharedDirectory)] = [:]
var bindsEver: Set<String> = []
var bindsAsked = 0
guard let bindFolders = BindFolders(run: run) else { fail("\(run)/binds cannot be made: \(String(cString: strerror(errno)))", 1) }
var devices: [VZDirectorySharingDeviceConfiguration] = [share, binds]
// x86-64 images through Rosetta, when macOS has it installed: the agent mounts the tag `rosetta` and registers it
// with binfmt_misc, and says `amd64` among its architectures. Without it (not installed, an Intel Mac) there is no
// device and the agent does not offer amd64.
if VZLinuxRosettaDirectoryShare.availability == .installed, let rosetta = try? VZLinuxRosettaDirectoryShare() {
    let device = VZVirtioFileSystemDeviceConfiguration(tag: "rosetta")
    device.share = rosetta
    devices.append(device)
}
cfg.directorySharingDevices = devices
do {
    // The data disk: the Mac's cache may hold what the guest wrote, until the guest asks for a flush (a container's
    // fsync). `.fsync` is macOS's fsync of the image; `.full` is an F_FULLFSYNC, which waits for the drive's medium and
    // makes a database's commit about twenty times slower. What covers a power cut without it: `imageflush.swift`.
    let attachment = try VZDiskImageStorageDeviceAttachment(url: URL(fileURLWithPath: data), readOnly: false, cachingMode: .cached, synchronizationMode: guestFlushes)
    let disk = VZVirtioBlockDeviceConfiguration(attachment: attachment)
    disk.blockDeviceIdentifier = "doze-data"
    cfg.storageDevices = [disk]
    try cfg.validate()
} catch { fail("configuration refused: \(error)", 1) }

imageFlush = ImageFlush(image: data, guest: guestFlushes)
if imageFlush == nil { fail("the data disk cannot be opened: \(String(cString: strerror(errno)))", 1) }

final class Watch: NSObject, VZVirtualMachineDelegate {
    func guestDidStop(_ virtualMachine: VZVirtualMachine) { log("the guest powered off"); cleanup(); exit(0) }
    func virtualMachine(_ virtualMachine: VZVirtualMachine, didStopWithError error: Error) { fail("the guest stopped: \(error)", 3) }
}
let watch = Watch()
let vm = VZVirtualMachine(configuration: cfg)
vm.delegate = watch
var state = "starting"
let startedMs = nowMs()
var deadlineMs: UInt64? = nil
var stopping = false

// ---- memory ------------------------------------------------------------------------------------------------

typealias Responsible = @convention(c) (pid_t) -> pid_t
let responsible: Responsible? = dlsym(UnsafeMutableRawPointer(bitPattern: -2), "responsibility_get_pid_responsible_for_pid").map { unsafeBitCast($0, to: Responsible.self) }
var knownVmPid: pid_t? = nil
/// The XPC service that holds the guest's memory.
func vmPid() -> pid_t? {
    if let known = knownVmPid, kill(known, 0) == 0 { return known }
    var pids = [pid_t](repeating: 0, count: 16384)
    let n = proc_listallpids(&pids, Int32(pids.count * MemoryLayout<pid_t>.size))
    for pid in pids.prefix(Int(max(n, 0))) where pid > 1 {
        var name = [CChar](repeating: 0, count: 256)
        proc_name(pid, &name, 256)
        if String(cString: name).hasPrefix("com.apple.Virtualization"), responsible?(pid) == getpid() { knownVmPid = pid; return pid }
    }
    return nil
}
/// What `footprint -p` reports for a process: its physical footprint.
func footprintOf(_ pid: pid_t) -> UInt64 { memoryOf(pid).footprint }
/// A process's physical footprint and resident size (what `ps` shows as RSS). For the VM's process the difference
/// is the guest's pages that macOS has compressed or swapped out: the only pages the balloon gives back to the Mac
/// (Virtualization.framework frees a ballooned page that is compressed at once, and keeps one that is resident).
func memoryOf(_ pid: pid_t) -> (footprint: UInt64, resident: UInt64) {
    var info = rusage_info_v4()
    let ok = withUnsafeMutablePointer(to: &info) {
        $0.withMemoryRebound(to: rusage_info_t?.self, capacity: 1) { proc_pid_rusage(pid, RUSAGE_INFO_V4, $0) }
    }
    return ok == 0 ? (info.ri_phys_footprint, info.ri_resident_size) : (0, 0)
}

/// The Mac's memory pressure as macOS rates it: 1 normal, 2 warn, 4 critical (0: not known).
func memoryPressure() -> Int {
    var level: Int32 = 0
    var size = MemoryLayout<Int32>.size
    return sysctlbyname("kern.memorystatus_vm_pressure_level", &level, &size, nil, 0) == 0 ? Int(level) : 0
}

// ---- vsock connections and Unix sockets -------------------------------------------------------------------

/// One vsock connection to the guest's port, tried again every 2 ms while the guest does not listen yet
/// (the framework has no event for "the guest now listens").
func dial(_ port: UInt32, until deadline: Date, _ done: @escaping (VZVirtioSocketConnection?) -> Void) {
    DispatchQueue.main.async {
        guard let device = vm.socketDevices.first as? VZVirtioSocketDevice else { done(nil); return }
        device.connect(toPort: port) { result in
            switch result {
            case .success(let connection): done(connection)
            case .failure:
                if Date() < deadline { DispatchQueue.main.asyncAfter(deadline: .now() + .milliseconds(2)) { dial(port, until: deadline, done) } } else { done(nil) }
            }
        }
    }
}
func listenUnix(_ path: String) -> Int32 {
    unlink(path)
    let listener = socket(AF_UNIX, SOCK_STREAM, 0)
    var address = sockaddr_un()
    address.sun_family = sa_family_t(AF_UNIX)
    guard path.utf8.count < MemoryLayout.size(ofValue: address.sun_path) else { fail("socket path too long: \(path)", 64) }
    withUnsafeMutableBytes(of: &address.sun_path) { raw in raw.copyBytes(from: path.utf8) }
    let bound = withUnsafePointer(to: &address) {
        $0.withMemoryRebound(to: sockaddr.self, capacity: 1) { bind(listener, $0, socklen_t(MemoryLayout<sockaddr_un>.size)) }
    }
    guard bound == 0, listen(listener, 256) == 0 else { fail("cannot listen on \(path): \(String(cString: strerror(errno)))", 1) }
    chmod(path, 0o600)
    return listener
}
/// The daemon's control connection, while it holds one: the agent serves one at a time (`stop`). Main queue only.
weak var daemonsControl: VZVirtioSocketConnection?
// ---- vsock connections handed over whole ---------------------------------------------------------------------

/// Sends `k` and the connection's number with `fd` as SCM_RIGHTS, or `x` alone (no descriptor).
func sendDescriptor(_ socket: Int32, _ fd: Int32?, _ number: UInt64) -> Bool {
    var bytes = [UInt8](repeating: 0, count: fd == nil ? 1 : 9)
    bytes[0] = fd == nil ? UInt8(ascii: "x") : UInt8(ascii: "k")
    if fd != nil { for i in 0..<8 { bytes[1 + i] = UInt8(truncatingIfNeeded: number >> (56 - 8 * UInt64(i))) } }
    let control = UnsafeMutableRawPointer.allocate(byteCount: 16, alignment: 8)
    defer { control.deallocate() }
    return bytes.withUnsafeMutableBytes { raw -> Bool in
        var iov = iovec(iov_base: raw.baseAddress, iov_len: raw.count)
        return withUnsafeMutablePointer(to: &iov) { vector -> Bool in
            var message = msghdr()
            message.msg_iov = vector
            message.msg_iovlen = 1
            if let fd = fd {
                // struct cmsghdr { socklen_t len; int level; int type; } and the descriptor: CMSG_LEN(4) is 16 here.
                control.storeBytes(of: UInt32(16), toByteOffset: 0, as: UInt32.self)
                control.storeBytes(of: Int32(SOL_SOCKET), toByteOffset: 4, as: Int32.self)
                control.storeBytes(of: Int32(SCM_RIGHTS), toByteOffset: 8, as: Int32.self)
                control.storeBytes(of: fd, toByteOffset: 12, as: Int32.self)
                message.msg_control = control
                message.msg_controllen = 16
            }
            while true {
                let n = sendmsg(socket, &message, 0)
                if n == raw.count { return true }
                if n < 0 && errno == EINTR { continue }
                log("a vsock connection could not be handed over: sent \(n), \(String(cString: strerror(errno)))")
                return false
            }
        }
    }
}
/// One client of vsock.sock. Its replies are written in order on a queue of its own (never the VM's). The
/// framework's connection objects it was handed stay here (on the main queue) until it says it is done with each:
/// a connection object closed while the receiver still uses the descriptor breaks the connection, now and then.
/// Its socket is closed once it has stopped asking and every connection it asked for is answered; what it held
/// is closed with it.
final class Handover {
    let socket: Int32
    let queue = DispatchQueue(label: "handover")
    var pending = 0
    var ended = false
    var closed = false
    /// On the main queue only.
    var held: [UInt64: VZVirtioSocketConnection] = [:]
    init(_ socket: Int32) { self.socket = socket }
    func reply(_ fd: Int32?, _ number: UInt64) {
        queue.async {
            if !self.closed && !sendDescriptor(self.socket, fd, number) { self.ended = true }
            if let fd = fd { close(fd) }
            self.pending -= 1
            self.closeIfDone()
        }
    }
    func closeIfDone() {
        if ended && pending == 0 && !closed {
            closed = true
            close(socket)
            DispatchQueue.main.async { for connection in self.held.values { connection.close() }; self.held.removeAll() }
        }
    }
    /// The client is done with a connection: its descriptors are closed, so the framework's may be. A moment
    /// later: what the client wrote last may still be on its way into the guest.
    func release(_ number: UInt64) {
        DispatchQueue.main.asyncAfter(deadline: .now() + .milliseconds(100)) { self.held.removeValue(forKey: number)?.close() }
    }
}
var failedHandovers = 0
var nextHandover: UInt64 = 1
/// `count` connections to the guest's `port`, all asked for at once; each is handed over as it is made (a
/// duplicate of its descriptor) and its object kept until released. Keeping the object keeps its descriptor open
/// while the duplicate is in flight too: a socket that is only in flight is now and then flushed by macOS's
/// collector of descriptors in flight when other Unix sockets close, and its receiver reads its end at once
/// (seen in the engine's tests with a stand-in helper that closed its copy).
func handOver(_ port: UInt32, _ count: Int, _ to: Handover) {
    to.queue.sync { to.pending += count }
    DispatchQueue.main.async {
        guard let device = vm.socketDevices.first as? VZVirtioSocketDevice else {
            for _ in 0..<count { to.reply(nil, 0) }
            return
        }
        for _ in 0..<count {
            device.connect(toPort: port) { result in
                switch result {
                case .success(let connection):
                    let fd = dup(connection.fileDescriptor)
                    if fd < 0 { connection.close(); to.reply(nil, 0); return }
                    let number = nextHandover
                    nextHandover += 1
                    to.held[number] = connection
                    if port == 10240 { daemonsControl = connection }
                    to.reply(fd, number)
                case .failure(let error):
                    if failedHandovers < 3 { log("a vsock connection to port \(port) failed: \(error)") }
                    failedHandovers += 1
                    to.reply(nil, 0)
                }
            }
        }
    }
}
func serveHandover(_ path: String) {
    let listener = listenUnix(path)
    Thread.detachNewThread {
        while true {
            let client = accept(listener, nil, nil)
            if client < 0 { continue }
            let handover = Handover(client)
            Thread.detachNewThread {
                var line = [UInt8]()
                var buffer = [UInt8](repeating: 0, count: 4096)
                reading: while true {
                    let n = readWaiting(client, &buffer, buffer.count)
                    if n <= 0 { break }
                    for b in buffer.prefix(n) {
                        if b != 10 { if line.count < 64 { line.append(b) }; continue }
                        let words = String(decoding: line, as: UTF8.self).split(separator: " ")
                        line.removeAll()
                        if words.count == 2, words[0] == "c", let number = UInt64(words[1]) {
                            handover.release(number)
                            continue
                        }
                        guard words.count == 2, let port = UInt32(words[0]), let count = Int(words[1]), count > 0, count <= 1024 else { break reading }
                        handOver(port, count, handover)
                    }
                }
                handover.queue.async { handover.ended = true; handover.closeIfDone() }
            }
        }
    }
}
// Every connection handed over holds a descriptor here until it is released: more than the default 256.
do {
    var limit = rlimit()
    if getrlimit(RLIMIT_NOFILE, &limit) == 0 {
        limit.rlim_cur = min(limit.rlim_max, 65536)
        setrlimit(RLIMIT_NOFILE, &limit)
    }
}

// ---- stopping ----------------------------------------------------------------------------------------------

/// Asks the agent to shut down over a control connection of this process's own, once the daemon's is ended (it closed
/// it, or is gone, or is ended here with this process: the agent would not hear this one before), and stops the VM hard if
/// the guest has not powered off after the grace. Containers that still run are asked to end by their own stop signals
/// first, for 8 s at the most (`SHUTDOWN_SECS` of the guest protocol). The last thing the guest does is to put on the disk
/// what containers wrote and nobody flushed. That takes as long as there is much of it, so it has a wait of its own
/// (`waitForFlush`): the grace is for the rest.
func stop(graceMs: Int) {
    DispatchQueue.main.async {
        if stopping { return }
        stopping = true
        state = "stopping"
        // Every copy of the descriptor ends with it, the daemon's too.
        if let daemons = daemonsControl, daemons.fileDescriptor >= 0 { endBothWays(daemons.fileDescriptor) }
        var asked = false
        dial(10240, until: Date().addingTimeInterval(Double(graceMs) / 1000)) { connection in
            guard let connection = connection else { return }
            asked = true
            let fd = connection.fileDescriptor
            let text = "{\"proto\":2,\"peer\":\"vmm\"}\n{\"id\":1,\"op\":\"shutdown\"}\n"
            _ = text.withCString { write(fd, $0, strlen($0)) }
            // Keep the connection until the guest is gone: the agent answers `done` on it as its last frame.
            DispatchQueue.main.asyncAfter(deadline: .now() + .milliseconds(graceMs)) { connection.close() }
        }
        DispatchQueue.main.asyncAfter(deadline: .now() + .milliseconds(graceMs)) {
            // A guest that was never asked is not on its way out: what it writes is no last flush.
            if !asked { return stopHard("the guest could not be asked to power off in \(graceMs) ms") }
            flushing = true
            waitForFlush(FlushWait(image: data))
        }
    }
}
/// Whether the guest is past its grace and still writes to the data disk (admin op `status`): the daemon then waits too.
var flushing = false
/// Looks every 250 ms whether the guest gets on with it (`lastflush.swift`). Its power-off ends this process, and with it
/// the wait.
func waitForFlush(_ wait: FlushWait) {
    DispatchQueue.main.asyncAfter(deadline: .now() + .milliseconds(250)) {
        var wait = wait
        switch wait.look(after: 250, flushing: imageFlush?.isRunning == true) {
        case .goOn: return waitForFlush(wait)
        case .flush:
            imageFlush?.start()
            return waitForFlush(wait)
        case .over: break
        }
        stopHard("the guest did not power off, and wrote nothing to its disk for \(wait.quiet) ms")
    }
}
func stopHard(_ why: String) {
    log(why + "; stopping it")
    flushing = false
    vm.stop { _ in cleanup(); exit(0) }
    DispatchQueue.main.asyncAfter(deadline: .now() + 2) { cleanup(); exit(0) }
}
var deadlineGeneration = 0
/// Sets or takes away the deadline, on the main queue, and answers once that is done: whether the VM is stopping
/// already (a deadline that fired before this call). A daemon that takes a warm VM over calls this with `nil`
/// before anything else; "stopping" tells it to wait for this process to end and start a VM of its own.
/// `nil` if it was not done in 5 s: a daemon that believed it had been would lose the VM under its containers.
func setDeadline(_ at: UInt64?) -> Bool? {
    let done = DispatchSemaphore(value: 0)
    var wasStopping = false
    DispatchQueue.main.async {
        wasStopping = stopping
        deadlineMs = at
        deadlineGeneration += 1
        let generation = deadlineGeneration
        done.signal()
        guard let at = at else { return }
        let now = nowMs()
        DispatchQueue.main.asyncAfter(deadline: .now() + .milliseconds(Int(at > now ? at - now : 0))) {
            if generation == deadlineGeneration { log("the warm window ended with nobody watching"); stop(graceMs: 3000) }
        }
    }
    if done.wait(timeout: .now() + 5) == .timedOut { return nil }
    return wasStopping
}

// ---- the heartbeat --------------------------------------------------------------------------------------------

// macOS lets a VM that the host has not touched for 10 to 20 s fall into a deeper idle, and the next start pays
// for it (about 100 ms). A round trip from the host to the agent every few seconds keeps it out of that idle; it
// runs while the VM runs (the warm window: a sleeping VM is stopped, and has no heartbeat), owned here so that it
// works with no daemon. It uses the agent's STREAM port, never the control port: the agent has one control
// connection, and a new one would take the daemon's place. The beat is a stream hello with a ticket nobody issued,
// which the agent refuses and closes: no state anywhere. `heartbeatOp` "stream" (the default), "connect" (open and
// close the vsock connection, no bytes) or "none", for the measurements (spikes/e0-containers/engine/heartbeat).
var heartbeatMs = Int(ProcessInfo.processInfo.environment["DOZE_VMM_HEARTBEAT_MS"] ?? "") ?? 0
var heartbeatOp = ProcessInfo.processInfo.environment["DOZE_VMM_HEARTBEAT_OP"] ?? "stream"
var heartbeatGeneration = 0

/// One beat. The answer is read on a thread of its own with a receive timeout: nothing blocks unbounded.
func beat() {
    if stopping || heartbeatOp == "none" || heartbeatMs <= 0 { return }
    let probe = heartbeatOp == "stream"
    dial(10241, until: Date().addingTimeInterval(1)) { connection in
        guard let connection = connection else { return }
        if !probe { connection.close(); return }
        let fd = connection.fileDescriptor
        Thread.detachNewThread {
            var timeout = timeval(tv_sec: 1, tv_usec: 0)
            setsockopt(fd, SOL_SOCKET, SO_RCVTIMEO, &timeout, socklen_t(MemoryLayout<timeval>.size))
            let hello = "{\"proto\":2,\"peer\":\"engine\",\"stream\":\"heartbeat\"}\n"
            _ = hello.withCString { write(fd, $0, strlen($0)) }
            var buffer = [UInt8](repeating: 0, count: 512)
            _ = read(fd, &buffer, buffer.count)
            DispatchQueue.main.async { connection.close() }
        }
    }
}
func scheduleHeartbeat() {
    heartbeatGeneration += 1
    let generation = heartbeatGeneration
    func next() {
        guard generation == heartbeatGeneration, heartbeatMs > 0 else { return }
        DispatchQueue.main.asyncAfter(deadline: .now() + .milliseconds(heartbeatMs)) {
            guard generation == heartbeatGeneration else { return }
            beat()
            next()
        }
    }
    next()
}

// ---- the admin channel ---------------------------------------------------------------------------------------

/// The directories the bind device shows from now on, all writable (a `:ro` bind is made read-only in the guest).
///
/// A directory that stays keeps its VZSharedDirectory object. The framework tells directories apart by the object, not by
/// the path: with a new object for the same path, every bind a running container has from that directory answers "No such
/// file or directory" from then on (seen on a real VM: the second `docker run -v` took the first container's folder away).
func showBinds(_ dirs: [String: String], gone: Set<String>) throws {
    let (mine, shown, ever) = DispatchQueue.main.sync { () -> (Int, [String: String], Set<String>) in
        bindsAsked += 1
        return (bindsAsked, bindsShown.mapValues { $0.path }, bindsEver)
    }
    try bindFolders.weigh(dirs, ever: ever)
    // Not on the main queue: a folder on a disk that has died may never answer.
    try bindFolders.turn(dirs, shown: shown, gone: gone)
    let done = DispatchSemaphore(value: 0)
    var refused: String? = "the main queue did not get to it"
    DispatchQueue.main.async {
        defer { done.signal() }
        // The daemon gave this one up and has asked for another set since.
        guard mine == bindsAsked else { refused = "another set was asked for"; return }
        let device = vm.directorySharingDevices.lazy.compactMap { $0 as? VZVirtioFileSystemDevice }.first { $0.tag == "doze-binds" }
        guard let device = device else { refused = "the VM has no device for them"; return }
        var kept: [String: (path: String, directory: VZSharedDirectory)] = [:]
        for (name, path) in dirs {
            if let held = bindsShown[name], held.path == path { kept[name] = held; continue }
            kept[name] = (path, VZSharedDirectory(url: URL(fileURLWithPath: bindFolders.link(name)), readOnly: false))
        }
        device.share = VZMultipleDirectoryShare(directories: kept.mapValues { $0.directory })
        bindFolders.forget(bindsShown.keys.filter { kept[$0] == nil })
        bindsShown = kept
        bindsEver.formUnion(dirs.values)
        refused = nil
    }
    let answered = done.wait(timeout: .now() + 5) == .success
    if !answered { throw Refused(why: "the main queue did not get to it") }
    if let why = refused { throw Refused(why: why) }
}

func admin(_ line: Data) -> [String: Any] {
    guard let request = (try? JSONSerialization.jsonObject(with: line)) as? [String: Any], let op = request["op"] as? String else {
        return ["ok": false, "error": "not a request"]
    }
    switch op {
    case "status":
        let child = vmPid()
        let guest = child.map(memoryOf) ?? (footprint: 0, resident: 0)
        return ["ok": true, "state": state, "pid": Int(getpid()), "vm_pid": child.map { Int($0) } ?? 0,
                "footprint_bytes": footprintOf(getpid()) + guest.footprint, "started_ms": startedMs,
                "vm_footprint_bytes": guest.footprint, "vm_resident_bytes": guest.resident, "pressure": memoryPressure(),
                "flushing": flushing || imageFlush?.isLast == true,
                "deadline_ms": deadlineMs.map { $0 as Any } ?? NSNull()]
    case "stop":
        stop(graceMs: (request["grace_ms"] as? Int) ?? 3000)
        return ["ok": true]
    case "balloon":
        // {"op":"balloon","target_mb":N}: the memory the guest may keep; the rest is asked back from it. The whole
        // of it (the configured size) lets it all go back to the guest.
        let target = ((request["target_mb"] as? NSNumber)?.uint64Value ?? (cfg.memorySize >> 20)) << 20
        DispatchQueue.main.async {
            if let balloon = vm.memoryBalloonDevices.first as? VZVirtioTraditionalMemoryBalloonDevice {
                balloon.targetVirtualMachineMemorySize = min(max(target, 128 << 20), cfg.memorySize)
            }
        }
        return ["ok": true]
    case "binds":
        do { try showBinds(request["dirs"] as? [String: String] ?? [:], gone: Set(request["gone"] as? [String] ?? [])) } catch {
            return ["ok": false, "error": (error as? Refused)?.why ?? "\(error)"]
        }
        return ["ok": true, "keeps": true]
    case "heartbeat":
        // {"op":"heartbeat","every_ms":N,"request":"stream"|"connect"|"none"}: for the measurements.
        let every = (request["every_ms"] as? Int) ?? heartbeatMs
        let what = (request["request"] as? String) ?? heartbeatOp
        DispatchQueue.main.async {
            heartbeatMs = every
            heartbeatOp = what
            scheduleHeartbeat()
        }
        return ["ok": true]
    case "flush-failed":
        // Answered when a full flush of the data disk has failed, and not before: the daemon leaves one such request open.
        guard let flushes = imageFlush else { return ["ok": false] }
        return ["ok": true, "why": flushes.waitForFailure()]
    case "deadline":
        guard let wasStopping = setDeadline((request["at_ms"] as? NSNumber)?.uint64Value) else {
            return ["ok": false, "error": "the main queue did not get to it"]
        }
        return ["ok": true, "stopping": wasStopping]
    default:
        return ["ok": false, "error": "unknown op \(op)"]
    }
}
func serveAdmin(_ path: String) {
    let listener = listenUnix(path)
    Thread.detachNewThread {
        while true {
            let client = accept(listener, nil, nil)
            if client < 0 { continue }
            Thread.detachNewThread {
                let line = requestLine { readWaiting(client, $0, $1) }
                let said = line.map(admin) ?? ["ok": false, "error": "the request is over \(longestRequest) bytes"]
                var answer = (try? JSONSerialization.data(withJSONObject: said)) ?? Data("{\"ok\":false}".utf8)
                answer.append(10)
                answer.withUnsafeBytes { _ = write(client, $0.baseAddress, answer.count) }
                close(client)
            }
        }
    }
}

serveHandover(sockets[1])
// The one line on standard output, which the daemon that started this process reads through a pipe: vsock.sock is
// bound, so it may ask for connections now (each is tried again until the agent listens).
print("!listening")
fflush(stdout)
for s in [SIGTERM, SIGINT] {
    signal(s, SIG_IGN)
    let source = DispatchSource.makeSignalSource(signal: s, queue: .main)
    // The Mac shuts down, or someone ends this process: containers may be running. The agent gives them 8 s
    // to end, and has two to kill the rest, unmount and power off.
    source.setEventHandler { stop(graceMs: 10000) }
    source.resume()
    _ = Unmanaged.passRetained(source as AnyObject)
}
// The VM's names, resolved by the Mac (dns.swift): listening before the VM starts, so that the agent's first
// question, at the first moment of the boot, finds the port open (one that is refused makes the agent use the NAT).
serveHostDNS(vm)
// Containers' connections to the Mac's loopback (hostloop.swift), from the same moment.
serveHostLoopback(vm)
// The guest's word before a trim (imageflush.swift).
imageFlush?.serve(vm)
if !BeforeSleep(flush: { done in imageFlush?.start(then: done) ?? done() }).listen() {
    log("macOS does not tell this process of its sleep: what is written right before it may not survive an empty battery")
}
vm.start { result in
    switch result {
    case .failure(let error): fail("start failed: \(error)", 1)
    case .success:
        state = "running"
        scheduleHeartbeat()
        // The admin socket appears only now: a daemon that finds it knows the framework accepted the VM.
        serveAdmin(sockets[0])
    }
}
RunLoop.main.run()
