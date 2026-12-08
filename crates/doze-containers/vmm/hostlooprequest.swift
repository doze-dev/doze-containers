// A request the VM's agent sends the helper for a connection to the Mac's loopback (`hostloop.swift`), and the
// frames that follow it. Pure: no I/O, so that it is fuzzed on its own (`fuzz/fuzz_targets/fuzz_host_loopback.swift`).
//
// A request is exactly 3 bytes: the version (1), then the port, big-endian, not 0. It names no address: the helper
// connects to the Mac's loopback and nothing else. Anything else is not a request, and the connection is ended.

/// The only version of a request.
let hostLoopbackVersion: UInt8 = 1
/// How long a request is.
let hostLoopbackRequestLength = 3

/// The answers: connected (the bytes follow), refused (nothing listens on the Mac's loopback), failed (not tried).
let hostLoopbackConnected: UInt8 = 0
let hostLoopbackRefused: UInt8 = 1
let hostLoopbackFailed: UInt8 = 2

// fuzz:parser fuzz_host_loopback
/// The port a request asks for, or nil.
func parseLoopbackRequest(_ bytes: [UInt8]) -> UInt16? {
    guard bytes.count == hostLoopbackRequestLength, bytes.first == hostLoopbackVersion else { return nil }
    let port = UInt16(bytes[1]) << 8 | UInt16(bytes[2])
    return port == 0 ? nil : port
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
