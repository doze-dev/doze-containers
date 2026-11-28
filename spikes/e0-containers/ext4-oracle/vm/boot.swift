// boot KERNEL INITRD MEM_MB "extra kernel command line" DISK...
// Boots a Linux guest on Virtualization.framework with each DISK attached read-write as a virtio block device (in
// order: /dev/vda, /dev/vdb, ...), copies the guest's console to stdout, and exits when the guest prints DOZE-DONE.
import Foundation
import Virtualization

let a = CommandLine.arguments
guard a.count >= 5 else { print("usage: boot KERNEL INITRD MEM_MB CMDLINE DISK..."); exit(64) }
let cfg = VZVirtualMachineConfiguration()
cfg.platform = VZGenericPlatformConfiguration()
cfg.cpuCount = 2
cfg.memorySize = UInt64(a[3])! << 20
let loader = VZLinuxBootLoader(kernelURL: URL(fileURLWithPath: a[1]))
loader.initialRamdiskURL = URL(fileURLWithPath: a[2])
loader.commandLine = "console=hvc0 rdinit=/init quiet " + a[4]
cfg.bootLoader = loader
let toGuest = Pipe(), fromGuest = Pipe()
let serial = VZVirtioConsoleDeviceSerialPortConfiguration()
serial.attachment = VZFileHandleSerialPortAttachment(fileHandleForReading: toGuest.fileHandleForReading, fileHandleForWriting: fromGuest.fileHandleForWriting)
cfg.serialPorts = [serial]
cfg.entropyDevices = [VZVirtioEntropyDeviceConfiguration()]
do {
    cfg.storageDevices = try a[5...].map {
        VZVirtioBlockDeviceConfiguration(attachment: try VZDiskImageStorageDeviceAttachment(url: URL(fileURLWithPath: $0), readOnly: false, cachingMode: .automatic, synchronizationMode: .full))
    }
    try cfg.validate()
} catch { print("configuration refused: \(error)"); exit(1) }
let vm = VZVirtualMachine(configuration: cfg)
let started = Date()
var seen = ""
fromGuest.fileHandleForReading.readabilityHandler = { handle in
    let data = handle.availableData
    FileHandle.standardOutput.write(data)
    seen += String(decoding: data, as: UTF8.self)
    if seen.contains("DOZE-DONE") {
        print(String(format: "host: done %.0f ms after start", Date().timeIntervalSince(started) * 1000))
        exit(0)
    }
}
vm.start { result in
    if case .failure(let error) = result { print("start failed: \(error)"); exit(1) }
}
DispatchQueue.main.asyncAfter(deadline: .now() + 180) { print("host: TIMEOUT"); exit(2) }
RunLoop.main.run()
