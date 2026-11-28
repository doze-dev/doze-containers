// Virtualization.framework harness for the Doze Containers experiments.
//
//   vzharness KERNEL INITRD MEM_MB scenario
//     scenario:  boot N      boot N times, print time to the guest's READY line
//                full        boot, pause/resume, memory + balloon, save/restore
//
// The guest is Alpine's root filesystem as an initramfs on Kiri's kernel; /init prints READY and a TICK every 100 ms and then
// runs a shell on the console, which this program drives through a pipe.
import Foundation
import Virtualization

setvbuf(stdout, nil, _IOLBF, 0)
let args = CommandLine.arguments
guard args.count >= 5 else { print("usage: vzharness KERNEL INITRD MEM_MB boot N | full"); exit(2) }
let kernelURL = URL(fileURLWithPath: args[1])
let initrdURL = URL(fileURLWithPath: args[2])
let memMB = UInt64(args[3])!
let scenario = args[4]

func now() -> Double { var t = timespec(); clock_gettime(CLOCK_MONOTONIC_RAW, &t); return Double(t.tv_sec) + Double(t.tv_nsec) / 1e9 }
func footprintMB(_ pid: Int) -> Double {
    let p = Process(); p.executableURL = URL(fileURLWithPath: "/usr/bin/footprint"); p.arguments = ["-p", String(pid)]
    let o = Pipe(); p.standardOutput = o; p.standardError = Pipe(); try? p.run()
    let data = o.fileHandleForReading.readDataToEndOfFile(); p.waitUntilExit()
    let s = String(data: data, encoding: .utf8) ?? ""
    guard let r = s.range(of: "Footprint: ") else { return 0 }
    let rest = s[r.upperBound...].split(separator: " ", maxSplits: 2)
    guard rest.count >= 2, let v = Double(rest[0]) else { return 0 }
    switch rest[1] { case "GB": return v * 1024; case "MB": return v; case "KB": return v / 1024; default: return v / 1048576 }
}
// physical footprint (what the machine really holds, compressed pages included) of each Virtualization VM process, not ps's RSS
func psRows() -> [Int: Double] {
    let p = Process(); p.executableURL = URL(fileURLWithPath: "/bin/ps"); p.arguments = ["-axo", "pid=,command="]
    let o = Pipe(); p.standardOutput = o; try? p.run()
    let data = o.fileHandleForReading.readDataToEndOfFile()
    p.waitUntilExit()
    let s = String(data: data, encoding: .utf8) ?? ""
    var r: [Int: Double] = [:]
    for l in s.split(separator: "\n") where l.contains("com.apple.Virtualization.VirtualMachine") {
        let f = l.split(separator: " ", maxSplits: 1, omittingEmptySubsequences: true)
        if f.count >= 1, let pid = Int(f[0]) { r[pid] = 0 }
    }
    return r
}
func vmFootprint(_ base: Set<Int>) -> Double {
    psRows().keys.filter { !base.contains($0) }.map { footprintMB($0) }.reduce(0, +)
}

final class Guest: @unchecked Sendable {
    let lock = NSLock()
    var ready: Double? = nil
    var lastTick: Double = 0
    var ticks = 0
    var marks: [String: Double] = [:]
    let inPipe = Pipe(), outPipe = Pipe()
    var buf = ""
    func attach() {
        outPipe.fileHandleForReading.readabilityHandler = { [self] h in
            let d = h.availableData
            guard !d.isEmpty else { return }
            let s = String(decoding: d, as: UTF8.self).replacingOccurrences(of: "\r\n", with: "\n").replacingOccurrences(of: "\r", with: "\n")
            let t = now()
            if ProcessInfo.processInfo.environment["VZ_DEBUG"] != nil { FileHandle.standardError.write(d) }
            lock.lock(); buf += s
            while let i = buf.firstIndex(of: "\n") {
                let line = String(buf[buf.startIndex..<i]).trimmingCharacters(in: .whitespacesAndNewlines)
                buf.removeSubrange(buf.startIndex...i)
                if line.hasPrefix("READY") { if ready == nil { ready = t } }
                else if line.hasPrefix("TICK") { lastTick = t; ticks += 1 }
                else if line.hasPrefix("MARK_") { marks[String(line.dropFirst(5))] = t }
            }
            lock.unlock()
        }
    }
    func send(_ cmd: String) {
        let safe = cmd.replacingOccurrences(of: "echo ([A-Za-z0-9]+_DONE)", with: "echo \"MAR\"\"K_$1\"", options: .regularExpression)
        inPipe.fileHandleForWriting.write((safe + "\n").data(using: .utf8)!)
    }
    func waitMark(_ m: String, timeout: Double = 30) async -> Double? {
        let t0 = now()
        while now() - t0 < timeout {
            lock.lock(); let v = marks[m]; lock.unlock()
            if let v = v { return v }
            try? await Task.sleep(nanoseconds: 2_000_000)
        }
        return nil
    }
    func waitReady(timeout: Double = 30) async -> Double? {
        let t0 = now()
        while now() - t0 < timeout {
            lock.lock(); let v = ready; lock.unlock()
            if let v = v { return v }
            try? await Task.sleep(nanoseconds: 1_000_000)
        }
        return nil
    }
    func waitTick(after: Double, timeout: Double = 10) async -> Double? {
        let t0 = now()
        while now() - t0 < timeout {
            lock.lock(); let v = lastTick; lock.unlock()
            if v > after { return v }
            try? await Task.sleep(nanoseconds: 1_000_000)
        }
        return nil
    }
}

let machineID = VZGenericMachineIdentifier()
func makeConfig(_ g: Guest) throws -> VZVirtualMachineConfiguration {
    let cfg = VZVirtualMachineConfiguration()
    let plat = VZGenericPlatformConfiguration(); plat.machineIdentifier = machineID
    cfg.platform = plat
    cfg.cpuCount = 2
    cfg.memorySize = memMB * 1024 * 1024
    let boot = VZLinuxBootLoader(kernelURL: kernelURL)
    boot.initialRamdiskURL = initrdURL
    boot.commandLine = ProcessInfo.processInfo.environment["VZ_DEBUG"] != nil ? "console=hvc0 rdinit=/init" : "console=hvc0 rdinit=/init quiet"
    cfg.bootLoader = boot
    let ser = VZVirtioConsoleDeviceSerialPortConfiguration()
    ser.attachment = VZFileHandleSerialPortAttachment(fileHandleForReading: g.inPipe.fileHandleForReading, fileHandleForWriting: g.outPipe.fileHandleForWriting)
    cfg.serialPorts = [ser]
    cfg.memoryBalloonDevices = [VZVirtioTraditionalMemoryBalloonDeviceConfiguration()]
    cfg.entropyDevices = [VZVirtioEntropyDeviceConfiguration()]
    if scenario == "rosetta" {
        // Rosetta for Linux: a virtio-fs share the guest mounts as tag "rosetta" and registers with binfmt_misc.
        let share = try VZLinuxRosettaDirectoryShare()
        let fs = VZVirtioFileSystemDeviceConfiguration(tag: "rosetta")
        fs.share = share
        cfg.directorySharingDevices = [fs]
    }
    try cfg.validate()
    return cfg
}

func fmt(_ x: Double) -> String { String(format: "%.1f", x) }

@MainActor func runBoot(_ n: Int) async {
    var times: [Double] = []
    for i in 0..<n {
        let g = Guest(); g.attach()
        let base = Set(psRows().keys)
        FileHandle.standardError.write("making config\n".data(using: .utf8)!)
        do {
            let cfg = try makeConfig(g)
            FileHandle.standardError.write("config ok\n".data(using: .utf8)!)
            let vm = VZVirtualMachine(configuration: cfg)
            let t0 = now()
            if ProcessInfo.processInfo.environment["VZ_DEBUG"] != nil { print("starting vm \(i + 1)") }
            try await vm.start()
            let t1 = now()
            if ProcessInfo.processInfo.environment["VZ_DEBUG"] != nil { print("start() returned") }
            let r = await g.waitReady()
            if let r = r { times.append((r - t0) * 1000); print("boot \(i + 1): start() returned \(fmt((t1 - t0) * 1000)) ms, guest READY at \(fmt((r - t0) * 1000)) ms") }
            else { print("boot \(i + 1): no READY within 30 s") }
            try await vm.stop()
        } catch { print("boot \(i + 1): error \(error)") }
        _ = base
        try? await Task.sleep(nanoseconds: 300_000_000)
    }
    times.sort()
    if !times.isEmpty { print("boot to READY: min \(fmt(times.first!)) p50 \(fmt(times[times.count / 2])) max \(fmt(times.last!)) ms (n=\(times.count), \(memMB) MB guest)") }
    exit(0)
}

@MainActor func runFull() async {
    let g = Guest(); g.attach()
    let base = Set(psRows().keys)
    func vmRSS() -> Double { vmFootprint(base) }
    do {
        let cfg = try makeConfig(g)
        let vm = VZVirtualMachine(configuration: cfg)
        let t0 = now()
        try await vm.start()
        guard let r = await g.waitReady() else { print("no READY"); exit(1) }
        print("boot: READY at \(fmt((r - t0) * 1000)) ms; host RSS of the VM process \(fmt(vmRSS())) MB (guest has \(memMB) MB)")
        try? await Task.sleep(nanoseconds: 500_000_000)

        // pause / resume
        let tp = now()
        try await vm.pause()
        let pauseMs = (now() - tp) * 1000
        let ticksAtPause = g.ticks
        try? await Task.sleep(nanoseconds: 1_000_000_000)
        let frozen = g.ticks == ticksAtPause
        print("pause: \(fmt(pauseMs)) ms; guest ticks frozen while paused: \(frozen); RSS paused \(fmt(vmRSS())) MB")
        let tr = now()
        try await vm.resume()
        let resumeMs = (now() - tr) * 1000
        let tk = await g.waitTick(after: tr)
        print("resume: call returned in \(fmt(resumeMs)) ms; first guest tick \(tk.map { fmt(($0 - tr) * 1000) } ?? "none") ms after resume")

        // memory: allocate 1 GB in the guest, then free it
        let rss0 = vmRSS()
        g.send("dd if=/dev/zero of=/dev/shm/x bs=1M count=1024 2>/dev/null; echo ALLOC_DONE")
        let ta = await g.waitMark("ALLOC_DONE", timeout: 60)
        let rss1 = vmRSS()
        print("guest wrote 1 GB to tmpfs: host RSS \(fmt(rss0)) -> \(fmt(rss1)) MB (\(ta != nil ? "done" : "timeout"))")
        g.send("rm /dev/shm/x; sync; echo FREE_DONE")
        _ = await g.waitMark("FREE_DONE")
        try? await Task.sleep(nanoseconds: 2_000_000_000)
        let rss2 = vmRSS()
        print("guest freed it: host RSS after 2 s \(fmt(rss2)) MB (does macOS get it back by itself? \(rss2 < rss1 - 300 ? "yes" : "no"))")

        // balloon
        if let bal = vm.memoryBalloonDevices.first as? VZVirtioTraditionalMemoryBalloonDevice {
            let target: UInt64 = 256 * 1024 * 1024
            let tb = now()
            bal.targetVirtualMachineMemorySize = target
            var settled = false
            var last = rss2
            while now() - tb < 20 {
                try? await Task.sleep(nanoseconds: 250_000_000)
                let r = vmRSS()
                print("  balloon +\(fmt(now() - tb)) s: host RSS \(fmt(r)) MB")
                if r < rss2 - 300 && abs(r - last) < 5 { settled = true; break }
                last = r
            }
            print("balloon to 256 MB: host RSS \(fmt(rss2)) -> \(fmt(vmRSS())) MB; settled: \(settled)")
            // pause with the balloon inflated, then resume and deflate
            try await vm.pause()
            let rssP = vmRSS()
            print("paused with balloon inflated: host RSS \(fmt(rssP)) MB")
            let t2 = now(); try await vm.resume()
            let tk2 = await g.waitTick(after: t2)
            print("resume from inflated: first tick \(tk2.map { fmt(($0 - t2) * 1000) } ?? "none") ms")
            bal.targetVirtualMachineMemorySize = memMB * 1024 * 1024
        } else { print("no balloon device") }

        // save / restore
        do {
            try cfg.validateSaveRestoreSupport()
            print("save/restore supported by this configuration")
            try await vm.pause()
            let url = URL(fileURLWithPath: FileManager.default.currentDirectoryPath + "/vm.state")
            try? FileManager.default.removeItem(at: url)
            let ts = now()
            try await vm.saveMachineStateTo(url: url)
            let saveMs = (now() - ts) * 1000
            let sz = ((try? FileManager.default.attributesOfItem(atPath: url.path)[.size]) as? NSNumber)?.doubleValue ?? 0
            print("save state: \(fmt(saveMs)) ms, file \(fmt(sz / 1e6)) MB")
            try await vm.stop()
            let g2 = Guest(); g2.attach()
            let cfg2 = try makeConfig(g2)
            let vm2 = VZVirtualMachine(configuration: cfg2)
            let tq = now()
            try await vm2.restoreMachineStateFrom(url: url)
            let restoreMs = (now() - tq) * 1000
            let tr2 = now()
            try await vm2.resume()
            let tk3 = await g2.waitTick(after: tr2)
            print("restore: \(fmt(restoreMs)) ms, resume then first tick \(tk3.map { fmt(($0 - tr2) * 1000) } ?? "none") ms; total \(fmt((now() - tq) * 1000)) ms")
            try await vm2.stop()
        } catch { print("save/restore: \(error)") }
    } catch { print("error: \(error)") }
    exit(0)
}

@MainActor func runSave() async {
    let g = Guest(); g.attach()
    let base = Set(psRows().keys)
    func vmRSS() -> Double { vmFootprint(base) }
    do {
        let cfg = try makeConfig(g)
        let vm = VZVirtualMachine(configuration: cfg)
        try await vm.start()
        guard await g.waitReady() != nil else { print("no READY"); exit(1) }
        let mb = Int(args.count > 5 ? args[5] : "512") ?? 512
        g.send("dd if=/dev/urandom of=/dev/shm/x bs=1M count=\(mb) 2>/dev/null; echo ALLOC_DONE")
        _ = await g.waitMark("ALLOC_DONE", timeout: 60)
        try? await Task.sleep(nanoseconds: 500_000_000)
        print("guest holds \(mb) MB of data; host RSS \(fmt(vmRSS())) MB")
        let balMB = Int(args.count > 6 ? args[6] : "0") ?? 0
        if balMB > 0, let bal = vm.memoryBalloonDevices.first as? VZVirtioTraditionalMemoryBalloonDevice {
            bal.targetVirtualMachineMemorySize = UInt64(balMB) * 1024 * 1024
            try? await Task.sleep(nanoseconds: 4_000_000_000)
            print("balloon to \(balMB) MB: host RSS \(fmt(vmRSS())) MB")
        }
        try await vm.pause()
        let url = URL(fileURLWithPath: FileManager.default.currentDirectoryPath + "/vm.state")
        try? FileManager.default.removeItem(at: url)
        let ts = now()
        try await vm.saveMachineStateTo(url: url)
        let sz = ((try? FileManager.default.attributesOfItem(atPath: url.path)[.size]) as? NSNumber)?.doubleValue ?? 0
        print("save: \(fmt((now() - ts) * 1000)) ms, file \(fmt(sz / 1e6)) MB")
        try await vm.stop()
        for i in 1...3 {
            let g2 = Guest(); g2.attach()
            let vm2 = VZVirtualMachine(configuration: try makeConfig(g2))
            let tq = now()
            try await vm2.restoreMachineStateFrom(url: url)
            let t1 = now()
            try await vm2.resume()
            let t2 = now()
            g2.send("ls -l /dev/shm/x | cut -d' ' -f5; echo CHECK_DONE")
            let ok = await g2.waitMark("CHECK_DONE", timeout: 10)
            print("restore \(i): restoreMachineState \(fmt((t1 - tq) * 1000)) ms, resume \(fmt((t2 - t1) * 1000)) ms, guest answered a command \(ok.map { fmt(($0 - tq) * 1000) } ?? "never") ms after restore began; host RSS \(fmt(vmRSS())) MB")
            try await vm2.stop()
        }
    } catch { print("error: \(error)") }
    exit(0)
}

@MainActor func runIdle() async {
    // idle MEM idle DATA_MB BALLOON_MB WAITS(csv): write DATA_MB into the guest, then for each wait: pause, wait, resume,
    // time a trivial command and a command that reads all the data back.
    let g = Guest(); g.attach()
    let base = Set(psRows().keys)
    func vmRSS() -> Double { vmFootprint(base) }
    let dataMB = Int(args.count > 5 ? args[5] : "256") ?? 256
    let balMB = Int(args.count > 6 ? args[6] : "0") ?? 0
    let waits = (args.count > 7 ? args[7] : "0,20,60").split(separator: ",").compactMap { Double($0) }
    func cmd(_ c: String, _ mark: String) async -> Double {
        let t = now(); g.send(c + "; echo " + mark)
        if let m = await g.waitMark(mark, timeout: 60) { return (m - t) * 1000 }
        return -1
    }
    do {
        let cfg = try makeConfig(g)
        let vm = VZVirtualMachine(configuration: cfg)
        try await vm.start()
        guard await g.waitReady() != nil else { print("no READY"); exit(1) }
        _ = await cmd("dd if=/dev/urandom of=/dev/shm/x bs=1M count=\(dataMB) 2>/dev/null", "W_DONE")
        if balMB > 0, let bal = vm.memoryBalloonDevices.first as? VZVirtioTraditionalMemoryBalloonDevice {
            bal.targetVirtualMachineMemorySize = UInt64(balMB) * 1024 * 1024
            try? await Task.sleep(nanoseconds: 4_000_000_000)
        }
        print("guest RAM \(memMB) MB, \(dataMB) MB of data in tmpfs, balloon \(balMB) MB; host RSS \(fmt(vmRSS())) MB")
        var k = 0
        for w in waits {
            k += 1
            let rssBefore = vmRSS()
            try await vm.pause()
            try? await Task.sleep(nanoseconds: UInt64(w * 1e9))
            let rssPaused = vmRSS()
            let tr = now()
            try await vm.resume()
            let ping = await cmd("true", "P\(k)_DONE")
            let touch = await cmd("cat /dev/shm/x > /dev/null", "T\(k)_DONE")
            let touch2 = await cmd("cat /dev/shm/x > /dev/null", "U\(k)_DONE")
            print("paused \(Int(w)) s: host RSS \(fmt(rssBefore)) -> \(fmt(rssPaused)) MB paused; after resume: trivial command \(fmt(ping)) ms, read all data \(fmt(touch)) ms (again: \(fmt(touch2)) ms); resume call to ping \(fmt((now() - tr) * 1000)) ms total")
        }
        try await vm.stop()
    } catch { print("error: \(error)") }
    exit(0)
}

@MainActor func runRunIdle() async {
    // runidle MEM: boot and leave the VM RUNNING (not paused) idle; after each gap time a trivial command and a short CPU burst.
    let g = Guest(); g.attach()
    let gaps = (args.count > 5 ? args[5] : "0.2,5,10,20,45").split(separator: ",").compactMap { Double($0) }
    func cmd(_ c: String, _ mark: String) async -> Double {
        let t = now(); g.send(c + "; echo " + mark)
        if let m = await g.waitMark(mark, timeout: 60) { return (m - t) * 1000 }
        return -1
    }
    do {
        let cfg = try makeConfig(g)
        let vm = VZVirtualMachine(configuration: cfg)
        try await vm.start()
        guard await g.waitReady() != nil else { print("no READY"); exit(1) }
        var k = 0
        for w in gaps {
            k += 1
            try? await Task.sleep(nanoseconds: UInt64(w * 1e9))
            let a = await cmd("true", "A\(k)_DONE")
            let b = await cmd("true", "B\(k)_DONE")
            let c = await cmd("i=0; while [ $i -lt 20000 ]; do i=$((i+1)); done", "C\(k)_DONE")
            let d = await cmd("i=0; while [ $i -lt 20000 ]; do i=$((i+1)); done", "D\(k)_DONE")
            print("idle \(w) s, VM running: first trivial command \(fmt(a)) ms, second \(fmt(b)) ms; CPU burst first \(fmt(c)) ms, again \(fmt(d)) ms")
        }
        try await vm.stop()
    } catch { print("error: \(error)") }
    exit(0)
}

@MainActor func runMemTouch() async {
    // memtouch MEM: write DATA_MB into the guest and free it, leave the VM RUNNING idle for each gap, then time re-allocating ALLOC_MB.
    let g = Guest(); g.attach()
    let base = Set(psRows().keys)
    func fp() -> Double { vmFootprint(base) }
    let dataMB = Int(args.count > 5 ? args[5] : "512") ?? 512
    let allocMB = Int(args.count > 6 ? args[6] : "128") ?? 128
    let gaps = (args.count > 7 ? args[7] : "0.2,20,45,90").split(separator: ",").compactMap { Double($0) }
    func cmd(_ c: String, _ mark: String) async -> Double {
        let t = now(); g.send(c + "; echo " + mark)
        if let m = await g.waitMark(mark, timeout: 90) { return (m - t) * 1000 }
        return -1
    }
    do {
        let cfg = try makeConfig(g)
        let vm = VZVirtualMachine(configuration: cfg)
        try await vm.start()
        guard await g.waitReady() != nil else { print("no READY"); exit(1) }
        let w0 = await cmd("dd if=/dev/zero of=/dev/shm/x bs=1M count=\(dataMB) 2>/dev/null", "W_DONE")
        _ = await cmd("rm /dev/shm/x", "F_DONE")
        print("wrote and freed \(dataMB) MB in the guest (the write took \(fmt(w0)) ms); footprint \(fmt(fp())) MB")
        var k = 0
        for w in gaps {
            k += 1
            let f0 = fp()
            try? await Task.sleep(nanoseconds: UInt64(w * 1e9))
            let f1 = fp()
            let a = await cmd("dd if=/dev/zero of=/dev/shm/y bs=1M count=\(allocMB) 2>/dev/null", "A\(k)_DONE")
            _ = await cmd("rm /dev/shm/y", "R\(k)_DONE")
            let b = await cmd("dd if=/dev/zero of=/dev/shm/y bs=1M count=\(allocMB) 2>/dev/null", "B\(k)_DONE")
            _ = await cmd("rm /dev/shm/y", "S\(k)_DONE")
            print("idle \(w) s (footprint \(fmt(f0)) -> \(fmt(f1)) MB): allocating \(allocMB) MB took \(fmt(a)) ms, again \(fmt(b)) ms")
        }
        try await vm.stop()
    } catch { print("error: \(error)") }
    exit(0)
}

@MainActor func runSrv() async {
    // srv MEM GAPS REPS: boot, leave the VM RUNNING idle, then after each gap start a real valkey-server in the guest and time how long
    // until `valkey-cli ping` answers PONG. No container runtime, no Kiri code: only Kiri's kernel and Virtualization.framework.
    let g = Guest(); g.attach()
    let gaps = (args.count > 5 ? args[5] : "0.2,25").split(separator: ",").compactMap { Double($0) }
    let reps = Int(args.count > 6 ? args[6] : "4") ?? 4
    func cmd(_ c: String, _ mark: String) async -> Double {
        let t = now(); g.send(c + "; echo " + mark)
        if let m = await g.waitMark(mark, timeout: 60) { return (m - t) * 1000 }
        return -1
    }
    let startCmd = "/usr/local/bin/valkey-server --save \"\" --appendonly no --port 6390 --bind 127.0.0.1 --protected-mode no \(ProcessInfo.processInfo.environment["VZ_DEBUG"] != nil ? "" : ">/dev/null 2>&1") & p=$!; until /usr/local/bin/valkey-cli -p 6390 ping 2>/dev/null | grep -q PONG; do :; done; kill $p; wait $p 2>/dev/null"
    do {
        let cfg = try makeConfig(g)
        let vm = VZVirtualMachine(configuration: cfg)
        try await vm.start()
        guard await g.waitReady() != nil else { print("no READY"); exit(1) }
        _ = await cmd(startCmd, "W0_DONE"); _ = await cmd(startCmd, "W1_DONE")
        var k = 0
        for w in gaps {
            var xs: [String] = []
            for _ in 0..<reps {
                k += 1
                try? await Task.sleep(nanoseconds: UInt64(w * 1e9))
                let pre = ProcessInfo.processInfo.environment["PREWARM"]
                var pw = ""
                if pre == "light" { pw = fmt(await cmd("true", "P\(k)_DONE")) + " + " }
                else if pre == "files" { pw = fmt(await cmd("cat /usr/local/bin/valkey-server /usr/local/bin/valkey-cli /usr/lib/libssl.so.3 /usr/lib/libcrypto.so.3 /usr/lib/libgcc_s.so.1 /lib/ld-musl-aarch64.so.1 /bin/busybox > /dev/null", "P\(k)_DONE")) + " + " }
                else if pre == "heavy" { pw = fmt(await cmd("i=0; while [ $i -lt 8000 ]; do i=$((i+1)); done; dd if=/dev/zero of=/dev/shm/w bs=1M count=64 2>/dev/null; rm /dev/shm/w", "P\(k)_DONE")) + " + " }
                xs.append(pw + fmt(await cmd(startCmd, "S\(k)_DONE")))
            }
            print("idle \(w) s, VM running, real valkey-server start to PONG: " + xs.joined(separator: ", ") + " ms")
        }
        try await vm.stop()
    } catch { print("error: \(error)") }
    exit(0)
}

@MainActor func runFresh() async {
    // fresh N: boot a new VM N times; right after READY, time one real valkey-server start to PONG, then stop the VM.
    let n = Int(args.count > 5 ? args[5] : "5") ?? 5
    for i in 0..<n {
        let g = Guest(); g.attach()
        let startCmd = "/usr/local/bin/valkey-server --save \"\" --appendonly no --port 6390 --bind 127.0.0.1 --protected-mode no >/dev/null 2>&1 & p=$!; until /usr/local/bin/valkey-cli -p 6390 ping 2>/dev/null | grep -q PONG; do :; done; kill $p; wait $p 2>/dev/null"
        do {
            let t0 = now()
            let vm = VZVirtualMachine(configuration: try makeConfig(g))
            try await vm.start()
            guard let r = await g.waitReady() else { print("no READY"); exit(1) }
            let t1 = now()
            g.send(startCmd + "; echo FRESH\(i)_DONE")
            let m = await g.waitMark("FRESH\(i)_DONE", timeout: 30)
            print("fresh VM \(i + 1): boot to READY \(fmt((r - t0) * 1000)) ms, then first valkey start to PONG \(fmt(((m ?? 0) - t1) * 1000)) ms, total \(fmt(((m ?? 0) - t0) * 1000)) ms")
            try await vm.stop()
        } catch { print("error: \(error)") }
    }
    exit(0)
}

@MainActor func runRosetta() async {
    // rosetta: does an x86_64 binary run in the guest through Rosetta, and what does it cost against the same work natively?
    let g = Guest(); g.attach()
    func cmd(_ c: String, _ mark: String) async -> Double {
        let t = now(); g.send(c + "; echo " + mark)
        if let m = await g.waitMark(mark, timeout: 90) { return (m - t) * 1000 }
        return -1
    }
    do {
        print("Rosetta availability: \(VZLinuxRosettaDirectoryShare.availability.rawValue) (0 not supported, 1 not installed, 2 installed)")
        let cfg = try makeConfig(g)
        let vm = VZVirtualMachine(configuration: cfg)
        try await vm.start()
        guard await g.waitReady() != nil else { print("no READY"); exit(1) }
        let loop = "i=0; while [ $i -lt 200000 ]; do i=$((i+1)); done"
        let nat0 = await cmd("/bin/busybox sh -c '\(loop)'", "N0_DONE")
        var nat: [String] = [], x86: [String] = [], x86first = ""
        let first = await cmd("/usr/local/bin/busybox-x86 uname -m", "X0_DONE")
        x86first = fmt(first)
        for k in 1...4 {
            nat.append(fmt(await cmd("/bin/busybox sh -c '\(loop)'", "N\(k)_DONE")))
            x86.append(fmt(await cmd("/usr/local/bin/busybox-x86 sh -c '\(loop)'", "X\(k)_DONE")))
        }
        let trivNat = await cmd("/bin/busybox true", "TN_DONE"), trivX86 = await cmd("/usr/local/bin/busybox-x86 true", "TX_DONE")
        print("first x86 command (uname -m, includes loading Rosetta): \(x86first) ms")
        print("200,000-iteration shell loop, native arm64 busybox: \(nat.joined(separator: ", ")) ms (first run \(fmt(nat0)))")
        print("200,000-iteration shell loop, x86_64 busybox through Rosetta: \(x86.joined(separator: ", ")) ms")
        print("trivial command: native \(fmt(trivNat)) ms, x86 \(fmt(trivX86)) ms")
        try await vm.stop()
    } catch { print("error: \(error)") }
    exit(0)
}

Task { @MainActor in
    FileHandle.standardError.write("task begin\n".data(using: .utf8)!)
    if scenario == "boot" { await runBoot(args.count > 5 ? Int(args[5]) ?? 5 : 5) } else if scenario == "save" { await runSave() } else if scenario == "idle" { await runIdle() } else if scenario == "runidle" { await runRunIdle() } else if scenario == "memtouch" { await runMemTouch() } else if scenario == "srv" { await runSrv() } else if scenario == "fresh" { await runFresh() } else if scenario == "rosetta" { await runRosetta() } else { await runFull() }
}
dispatchMain()
