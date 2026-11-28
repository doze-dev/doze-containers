// boot KERNEL INITRD MEM_MB "extra kernel command line" [SERIAL=]DISK...
//
// A copy of ../erofs-boot/boot.swift that carries the guest protocol. Boots a Linux guest on
// Virtualization.framework with each DISK attached read-only as a virtio block device (in order: /dev/vda,
// /dev/vdb, ...; with SERIAL= the disk also carries that serial number, which the agent can find it by), and two
// virtio consoles:
//
//   hvc0  the kernel's console and the agent's log    -> this process's standard error
//   hvc1  the control channel (doze-guest's protocol) <-> this process's standard input and output
//
// With DOZE_ONE_CONSOLE=1 in the environment there is only hvc0, and it is the control channel.
//
// Before the VM starts it prints one line, "!vm-start", on standard output, so that whoever drives it can time
// the boot from the same moment the framework is asked to start. It exits 0 when the guest powers off.
import Foundation
import Virtualization

let a = CommandLine.arguments
guard a.count >= 5 else {
    FileHandle.standardError.write("usage: boot KERNEL INITRD MEM_MB CMDLINE [SERIAL=]DISK...\n".data(using: .utf8)!)
    exit(64)
}
func fail(_ text: String, _ code: Int32) -> Never {
    FileHandle.standardError.write("host: \(text)\n".data(using: .utf8)!)
    exit(code)
}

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
let control = VZVirtioConsoleDeviceSerialPortConfiguration()
control.attachment = VZFileHandleSerialPortAttachment(fileHandleForReading: FileHandle.standardInput, fileHandleForWriting: FileHandle.standardOutput)
// DOZE_ONE_CONSOLE=1: one console only, shared by the kernel's messages and the control channel (the agent's
// fallback when there is no hvc1). The agent then quietens the kernel and sends its own log as noise lines.
cfg.serialPorts = ProcessInfo.processInfo.environment["DOZE_ONE_CONSOLE"] == nil ? [console, control] : [control]
cfg.entropyDevices = [VZVirtioEntropyDeviceConfiguration()]
do {
    cfg.storageDevices = try a[5...].map { arg in
        let parts = arg.split(separator: "=", maxSplits: 1).map(String.init)
        let path = parts.count == 2 ? parts[1] : arg
        let disk = VZVirtioBlockDeviceConfiguration(attachment: try VZDiskImageStorageDeviceAttachment(url: URL(fileURLWithPath: path), readOnly: true))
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
FileHandle.standardOutput.write("!vm-start\n".data(using: .utf8)!)
vm.start { result in
    if case .failure(let error) = result { fail("start failed: \(error)", 1) }
}
let limit = Double(ProcessInfo.processInfo.environment["DOZE_BOOT_TIMEOUT"] ?? "600") ?? 600
DispatchQueue.main.asyncAfter(deadline: .now() + limit) { fail("TIMEOUT after \(Int(limit)) s", 2) }
RunLoop.main.run()
