// UDP from containers to the Mac (decision 0026): a version 3 request (`hostlooprequest.swift`) on the same vsock
// port as TCP's. The agent in the VM catches a container's UDP to the router (`host.docker.internal`) or to the doze
// zone's block and opens one connection here per container socket and destination. This opens a UDP socket on the
// Mac connected to the address (the zone address, or 127.0.0.1 for the Mac's loopback, ::1 when that refuses),
// answers "connected", and carries each datagram both ways with its two-byte length.
//
// - A datagram this sends to 198.19.x.y leaves through doze's network daemon with the Mac's own address as its source,
//   so the daemon translates it as it does any program's on the Mac.
// - A refusal on the Mac's socket (ECONNREFUSED: an ICMP port unreachable came back) goes to the agent as an empty
//   datagram, and the agent refuses the container's datagram in turn, so its client fails at once.
// - The agent ends the connection when the session has been quiet for 90 s; this ends with it. No socket listens on
//   the Mac for this, and nothing is sent to an address outside the block or loopback.

import Foundation

/// How long a wait for a datagram from the Mac's socket lasts before the carry looks whether it has ended.
let hostUDPPollMs: Int32 = 500
/// The Mac's send and receive buffers for one session: macOS sends no datagram larger than its send buffer (9,216
/// bytes by default), and a datagram up to UDP's 65,507 must go whole.
let hostUDPBuffer: Int32 = 2 * 65_536

/// A UDP socket connected to what `request` asks for: its zone address, or the Mac's loopback (127.0.0.1, or ::1
/// with `v6`).
func udpSocket(_ request: HostRequest, v6: Bool) -> Int32? {
    let family = v6 ? AF_INET6 : AF_INET
    let fd = socket(family, SOCK_DGRAM, 0)
    if fd < 0 { return nil }
    var on: Int32 = 1
    var size = hostUDPBuffer
    let length = socklen_t(MemoryLayout<Int32>.size)
    setsockopt(fd, SOL_SOCKET, SO_NOSIGPIPE, &on, length)
    setsockopt(fd, SOL_SOCKET, SO_SNDBUF, &size, length)
    setsockopt(fd, SOL_SOCKET, SO_RCVBUF, &size, length)
    var connected: Int32
    if v6 {
        var address = sockaddr_in6()
        address.sin6_len = UInt8(MemoryLayout<sockaddr_in6>.size)
        address.sin6_family = sa_family_t(AF_INET6)
        address.sin6_port = request.port.bigEndian
        address.sin6_addr = in6addr_loopback
        connected = withUnsafePointer(to: &address) {
            $0.withMemoryRebound(to: sockaddr.self, capacity: 1) { connect(fd, $0, socklen_t(MemoryLayout<sockaddr_in6>.size)) }
        }
    } else {
        var address = sockaddr_in()
        address.sin_len = UInt8(MemoryLayout<sockaddr_in>.size)
        address.sin_family = sa_family_t(AF_INET)
        address.sin_port = request.port.bigEndian
        address.sin_addr.s_addr = in_addr_t(request.address ?? 0x7f00_0001).bigEndian
        connected = withUnsafePointer(to: &address) {
            $0.withMemoryRebound(to: sockaddr.self, capacity: 1) { connect(fd, $0, socklen_t(MemoryLayout<sockaddr_in>.size)) }
        }
    }
    if connected != 0 { close(fd); return nil }
    return fd
}

/// One UDP session: the guest's connection and the Mac's socket, which moves from 127.0.0.1 to ::1 once when a
/// loopback session's first address refuses.
final class UDPCarry {
    let vm: Int32
    let request: HostRequest
    private let lock = NSLock()
    private var fd: Int32
    private var onV6 = false
    private var retired: [Int32] = []
    private var last: [UInt8] = []
    private var over = false

    init?(vm: Int32, request: HostRequest) {
        guard let fd = udpSocket(request, v6: false) else { return nil }
        self.vm = vm
        self.request = request
        self.fd = fd
    }

    private func locked<T>(_ work: () -> T) -> T { lock.lock(); defer { lock.unlock() }; return work() }

    var current: Int32 { locked { fd } }
    var ended: Bool { locked { over } }

    /// Ends the session for both threads.
    func end() { locked { over = true }; shutdown(vm, SHUT_RDWR) }

    /// One datagram to the guest, with its length; false if the guest's side is gone.
    func toGuest(_ bytes: UnsafeRawBufferPointer) -> Bool {
        locked {
            let header = datagramHeader(bytes.count)
            let wrote = header.withUnsafeBytes { writeAll(vm, $0) }
            return wrote && (bytes.isEmpty || writeAll(vm, bytes))
        }
    }

    /// The Mac's socket refused: a loopback session tries ::1 once with the last datagram, else the guest is told.
    func refused() {
        let moved: (Int32, [UInt8])? = locked {
            guard request.address == nil, !onV6, let six = udpSocket(request, v6: true) else { return nil }
            retired.append(fd)
            fd = six
            onV6 = true
            return (six, last)
        }
        if let (six, datagram) = moved {
            _ = datagram.withUnsafeBytes { send(six, $0.baseAddress, $0.count, 0) }
            return
        }
        _ = toGuest(UnsafeRawBufferPointer(start: nil, count: 0))
    }

    /// One datagram from the guest to the Mac's socket.
    func toMac(_ datagram: ArraySlice<UInt8>) {
        let fd: Int32 = locked { last = Array(datagram); return self.fd }
        let sent = datagram.withUnsafeBytes { send(fd, $0.baseAddress, $0.count, 0) }
        if sent < 0 && errno == ECONNREFUSED {
            // An earlier datagram's refusal, said on this send: pass it on, then send this one again.
            refused()
            _ = datagram.withUnsafeBytes { send(current, $0.baseAddress, $0.count, 0) }
        }
    }

    /// The guest's datagrams to the Mac, until the guest's side ends or sends a length that is not one.
    func fromGuest() {
        var buffer = [UInt8](repeating: 0, count: hostDatagramMost)
        var header = [UInt8](repeating: 0, count: 2)
        while !ended {
            let whole = header.withUnsafeMutableBytes { readExactly(vm, $0, 2) }
            guard whole, let length = parseDatagramLength(header) else { break }
            let read = length == 0 || buffer.withUnsafeMutableBytes { readExactly(vm, $0, length) }
            if !read { break }
            toMac(buffer[0..<length])
        }
        end()
    }

    /// The Mac's datagrams to the guest, until the session ends.
    func fromMac() {
        var buffer = [UInt8](repeating: 0, count: 65_536)
        while !ended {
            var waiting = pollfd(fd: current, events: Int16(POLLIN), revents: 0)
            let ready = poll(&waiting, 1, hostUDPPollMs)
            if ready <= 0 { continue }
            let got = buffer.withUnsafeMutableBytes { recv(waiting.fd, $0.baseAddress, $0.count, 0) }
            if got < 0 {
                if errno == ECONNREFUSED { refused() }
                continue
            }
            let sent = buffer.withUnsafeBytes { toGuest(UnsafeRawBufferPointer(rebasing: $0[0..<got])) }
            if !sent { end(); return }
        }
    }

    /// Closes the Mac's sockets.
    func close() { locked { ([fd] + retired).forEach { Darwin.close($0) } } }
}

/// Serves a version 3 request on the connection's thread: answers, then carries until either side ends.
func serveUDP(_ request: HostRequest, on vm: Int32, answer: (UInt8) -> Bool) {
    guard let carry = UDPCarry(vm: vm, request: request) else { _ = answer(hostLoopbackFailed); return }
    defer { carry.close() }
    guard answer(hostLoopbackConnected) else { return }
    let done = DispatchSemaphore(value: 0)
    let reader = Thread { carry.fromMac(); done.signal() }
    reader.stackSize = 512 * 1024
    reader.start()
    carry.fromGuest()
    done.wait()
}
