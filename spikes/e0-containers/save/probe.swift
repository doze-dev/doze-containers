// probe: which parts of the engine's VM configuration (vmm/vmm.swift) Virtualization.framework accepts for
// save/restore, as `validateSaveRestoreSupport()` says. Builds the helper's exact configuration, then the same with
// one device removed or changed at a time, and prints the framework's answer for each. Nothing is started.
//
//   probe KERNEL INITRD DISK LAYERS
import Foundation
import Virtualization

let a = CommandLine.arguments
guard a.count == 5 else { print("usage: probe KERNEL INITRD DISK LAYERS"); exit(64) }
let (kernel, initrd, disk, layers) = (a[1], a[2], a[3], a[4])

struct Variant {
    var name: String
    var net = true, vsock = true, balloon = true, entropy = true, console = true
    var layersShare = true, bindsShare = true, rosetta = true
    var caching: VZDiskImageCachingMode = .cached
    var sync: VZDiskImageSynchronizationMode = .fsync
    var disk = true
}

func config(_ v: Variant) throws -> VZVirtualMachineConfiguration {
    let cfg = VZVirtualMachineConfiguration()
    cfg.platform = VZGenericPlatformConfiguration()
    cfg.cpuCount = 4
    cfg.memorySize = 2048 << 20
    let loader = VZLinuxBootLoader(kernelURL: URL(fileURLWithPath: kernel))
    loader.initialRamdiskURL = URL(fileURLWithPath: initrd)
    loader.commandLine = "console=hvc0 rdinit=/init quiet swiotlb=noforce"
    cfg.bootLoader = loader
    if v.console {
        let console = VZVirtioConsoleDeviceSerialPortConfiguration()
        console.attachment = VZFileHandleSerialPortAttachment(fileHandleForReading: nil, fileHandleForWriting: FileHandle(fileDescriptor: open("/dev/null", O_WRONLY)))
        cfg.serialPorts = [console]
    }
    if v.entropy { cfg.entropyDevices = [VZVirtioEntropyDeviceConfiguration()] }
    if v.vsock { cfg.socketDevices = [VZVirtioSocketDeviceConfiguration()] }
    if v.balloon { cfg.memoryBalloonDevices = [VZVirtioTraditionalMemoryBalloonDeviceConfiguration()] }
    if v.net {
        let network = VZVirtioNetworkDeviceConfiguration()
        network.attachment = VZNATNetworkDeviceAttachment()
        cfg.networkDevices = [network]
    }
    var devices: [VZDirectorySharingDeviceConfiguration] = []
    if v.layersShare {
        let share = VZVirtioFileSystemDeviceConfiguration(tag: "doze-layers")
        share.share = VZSingleDirectoryShare(directory: VZSharedDirectory(url: URL(fileURLWithPath: layers), readOnly: true))
        devices.append(share)
    }
    if v.bindsShare {
        let binds = VZVirtioFileSystemDeviceConfiguration(tag: "doze-binds")
        binds.share = VZMultipleDirectoryShare(directories: [:])
        devices.append(binds)
    }
    if v.rosetta, VZLinuxRosettaDirectoryShare.availability == .installed {
        let device = VZVirtioFileSystemDeviceConfiguration(tag: "rosetta")
        device.share = try VZLinuxRosettaDirectoryShare()
        devices.append(device)
    }
    cfg.directorySharingDevices = devices
    if v.disk {
        let attachment = try VZDiskImageStorageDeviceAttachment(url: URL(fileURLWithPath: disk), readOnly: false, cachingMode: v.caching, synchronizationMode: v.sync)
        let d = VZVirtioBlockDeviceConfiguration(attachment: attachment)
        d.blockDeviceIdentifier = "doze-data"
        cfg.storageDevices = [d]
    }
    try cfg.validate()
    return cfg
}

print("Rosetta availability: \(VZLinuxRosettaDirectoryShare.availability.rawValue) (2 = installed)")
var variants: [Variant] = [Variant(name: "the helper's configuration")]
func with(_ name: String, _ change: (inout Variant) -> Void) { var v = Variant(name: name); change(&v); variants.append(v) }
with("without Rosetta") { $0.rosetta = false }
with("without the binds share (multiple directories)") { $0.bindsShare = false }
with("without the layers share (single directory)") { $0.layersShare = false }
with("without any share") { $0.rosetta = false; $0.bindsShare = false; $0.layersShare = false }
with("without NAT") { $0.net = false }
with("without vsock") { $0.vsock = false }
with("without the balloon") { $0.balloon = false }
with("without entropy") { $0.entropy = false }
with("without the console") { $0.console = false }
with("without the disk") { $0.disk = false }
with("disk uncached") { $0.caching = .uncached }
with("disk automatic caching") { $0.caching = .automatic }
with("disk sync full") { $0.sync = .full }
with("disk sync none") { $0.sync = .none }
for v in variants {
    do {
        let cfg = try config(v)
        do { try cfg.validateSaveRestoreSupport(); print("SUPPORTED    \(v.name)") }
        catch { print("REFUSED      \(v.name): \(error.localizedDescription) [\((error as NSError).domain) \((error as NSError).code)] \((error as NSError).userInfo)") }
    } catch { print("INVALID      \(v.name): \(error)") }
}
