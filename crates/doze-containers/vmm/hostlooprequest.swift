// A request the VM's agent sends the helper for a connection to the Mac (`hostloop.swift`), and the frames that
// follow it. Pure: no I/O, so that it is fuzzed on its own (`fuzz/fuzz_targets/fuzz_host_loopback.swift`).
//
// Two requests, told apart by their first byte:
// - version 1, exactly 3 bytes: the port, big-endian, not 0. It names no address: the helper connects to the Mac's
//   loopback.
// - version 2, exactly 7 bytes: an IPv4 address, then the port, big-endian, not 0. The address must be in the doze
//   zone's block on a Mac (198.19.0.0/17, doze's `doze-names` `pool.rs`): the `.doze` names' addresses, which doze's
//   network daemon answers only for connections made on the Mac. The helper connects to it and to nothing else.
// Anything else is not a request, and the connection is ended.

/// The request for the Mac's loopback.
let hostLoopbackVersion: UInt8 = 1
/// The request for an address in the doze zone's block.
let hostZoneVersion: UInt8 = 2
/// The doze zone's block: its first address and its mask (198.19.0.0/17).
let hostZoneNet: UInt32 = 0xC613_0000
let hostZoneMask: UInt32 = 0xFFFF_8000

/// How long a request of `version` is, or nil for a version there is none of.
func hostRequestLength(_ version: UInt8) -> Int? {
    switch version {
    case hostLoopbackVersion: return 3
    case hostZoneVersion: return 7
    default: return nil
    }
}

/// Whether `address` (host order) is in the doze zone's block.
func inHostZone(_ address: UInt32) -> Bool { address & hostZoneMask == hostZoneNet }

/// What a request asks for: the Mac's loopback (`address` nil) or an address in the zone's block (host order).
struct HostRequest: Equatable {
    let address: UInt32?
    let port: UInt16
}

/// The answers: connected (the bytes follow), refused (nothing listens there), failed (not tried).
let hostLoopbackConnected: UInt8 = 0
let hostLoopbackRefused: UInt8 = 1
let hostLoopbackFailed: UInt8 = 2

// fuzz:parser fuzz_host_loopback
/// What a whole request asks for, or nil.
func parseHostRequest(_ bytes: [UInt8]) -> HostRequest? {
    guard let version = bytes.first, let length = hostRequestLength(version), bytes.count == length else { return nil }
    let port = UInt16(bytes[length - 2]) << 8 | UInt16(bytes[length - 1])
    guard port != 0 else { return nil }
    if version == hostLoopbackVersion { return HostRequest(address: nil, port: port) }
    let address = bytes[1..<5].reduce(UInt32(0)) { $0 << 8 | UInt32($1) }
    return inHostZone(address) ? HostRequest(address: address, port: port) : nil
}

/// The longest frame either way after the answer (the dial port's, `doze_containers_proto::frames`).
let hostLoopbackMostFrame = 1 << 20

// fuzz:parser fuzz_host_loopback
/// A frame's length from its 4-byte big-endian header: 0 is the end of the guest's bytes; nil for a header that
/// is not 4 bytes or says more than `hostLoopbackMostFrame`, which ends the connection.
func parseFrameLength(_ header: [UInt8]) -> Int? {
    guard header.count == 4 else { return nil }
    let length = header.reduce(0) { $0 << 8 | Int($1) }
    return length <= hostLoopbackMostFrame ? length : nil
}

/// The 4-byte header of a frame of `length` bytes (at most `hostLoopbackMostFrame`).
func frameHeader(_ length: Int) -> [UInt8] {
    [UInt8(truncatingIfNeeded: length >> 24), UInt8(truncatingIfNeeded: length >> 16),
     UInt8(truncatingIfNeeded: length >> 8), UInt8(truncatingIfNeeded: length)]
}
