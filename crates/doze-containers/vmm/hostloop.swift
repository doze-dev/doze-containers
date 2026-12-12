// Connections from containers to the Mac's own loopback, as Docker Desktop and OrbStack give them. The agent in the
// VM catches a container's TCP connection to the Mac's address in the VM (`host.docker.internal`), connects to
// vsock port 10244 and sends the port (`hostlooprequest.swift`); this connects to 127.0.0.1 at that port, or to
// ::1 when 127.0.0.1 refuses, answers one byte, and then carries the bytes both ways as frames (each direction's
// end an empty frame: the framework does not pass a guest's half-close on) until both directions end.
//
// The agent also sends here a container's TCP connection to the doze zone's block (198.19.0.0/17, the `.doze`
// names' addresses), with the address: doze's network daemon answers those only for connections made on the Mac,
// so this connects to it from the Mac, and to no address outside the block (`hostlooprequest.swift`).
//
// UDP to either comes here too, as a version 3 request, and is carried by `hostloopudp.swift` (decision 0026).
//
// The Mac's side dials loopback or the zone's block only. No socket listens on the Mac for this. Nothing
// runs until a connection comes: the listener is the VM's socket device's, and each connection has two threads
// while it lives, at most `hostLoopbackMost` connections at once (past that the answer is "failed"). The agent asks
// here only after the VM's NAT failed (a zone connection: at once, with no NAT), so on "failed" or "refused" it closes
// the container's connection: there is no other road left to try.

import Foundation
import Virtualization

let hostLoopbackPort: UInt32 = 10244
let hostLoopbackMost = 256
/// How long a connect to loopback may take (a listener whose queue is full answers nothing).
let hostLoopbackConnectMs: Int32 = 2000

/// A connected socket for `request`, or why there is none: `refused` when every address tried said nothing
/// listens there. The Mac's loopback is 127.0.0.1, then ::1; a zone address is that address alone.
func dialHost(_ request: HostRequest) -> (fd: Int32?, refused: Bool) {
    let port = request.port
    let families = request.address == nil ? [AF_INET, AF_INET6] : [AF_INET]
    var refusals = 0
    for family in families {
        let fd = socket(family, SOCK_STREAM, 0)
        if fd < 0 { continue }
        var on: Int32 = 1
        setsockopt(fd, SOL_SOCKET, SO_NOSIGPIPE, &on, socklen_t(MemoryLayout<Int32>.size))
        setsockopt(fd, Int32(IPPROTO_TCP), TCP_NODELAY, &on, socklen_t(MemoryLayout<Int32>.size))
        let flags = fcntl(fd, F_GETFL)
        _ = fcntl(fd, F_SETFL, flags | O_NONBLOCK)
        var started: Int32
        if family == AF_INET {
            var address = sockaddr_in()
            address.sin_len = UInt8(MemoryLayout<sockaddr_in>.size)
            address.sin_family = sa_family_t(AF_INET)
            address.sin_port = port.bigEndian
            address.sin_addr.s_addr = in_addr_t(request.address ?? 0x7f00_0001).bigEndian
            started = withUnsafePointer(to: &address) {
                $0.withMemoryRebound(to: sockaddr.self, capacity: 1) { connect(fd, $0, socklen_t(MemoryLayout<sockaddr_in>.size)) }
            }
        } else {
            var address = sockaddr_in6()
            address.sin6_len = UInt8(MemoryLayout<sockaddr_in6>.size)
            address.sin6_family = sa_family_t(AF_INET6)
            address.sin6_port = port.bigEndian
            address.sin6_addr = in6addr_loopback
            started = withUnsafePointer(to: &address) {
                $0.withMemoryRebound(to: sockaddr.self, capacity: 1) { connect(fd, $0, socklen_t(MemoryLayout<sockaddr_in6>.size)) }
            }
        }
        var failure: Int32 = started == 0 ? 0 : errno
        if started != 0 && errno == EINPROGRESS {
            var waiting = pollfd(fd: fd, events: Int16(POLLOUT), revents: 0)
            if poll(&waiting, 1, hostLoopbackConnectMs) == 1 {
                var length = socklen_t(MemoryLayout<Int32>.size)
                getsockopt(fd, SOL_SOCKET, SO_ERROR, &failure, &length)
            } else {
                failure = ETIMEDOUT
            }
        }
        if failure == 0 {
            _ = fcntl(fd, F_SETFL, flags)
            return (fd, false)
        }
        close(fd)
        if failure == ECONNREFUSED { refusals += 1 }
    }
    return (nil, refusals == families.count)
}

/// Writes all of `bytes`; false if the descriptor would take no more.
func writeAll(_ fd: Int32, _ bytes: UnsafeRawBufferPointer) -> Bool {
    var sent = 0
    while sent < bytes.count {
        let wrote = write(fd, bytes.baseAddress! + sent, bytes.count - sent)
        if wrote < 0 && errno == EINTR { continue }
        if wrote <= 0 { return false }
        sent += wrote
    }
    return true
}

/// Reads exactly `count` bytes into `buffer`; false if the descriptor ended or failed first.
func readExactly(_ fd: Int32, _ buffer: UnsafeMutableRawBufferPointer, _ count: Int) -> Bool {
    var have = 0
    while have < count {
        let got = read(fd, buffer.baseAddress! + have, count - have)
        if got < 0 && errno == EINTR { continue }
        if got <= 0 { return false }
        have += got
    }
    return true
}

/// The guest's frames to the Mac's socket; at their end frame the socket's writing ends. Anything else that ends
/// them (the guest gone, a frame that is not one) ends the socket both ways.
func fromGuest(_ vm: Int32, to mac: Int32) {
    var buffer = [UInt8](repeating: 0, count: hostLoopbackMostFrame)
    var header = [UInt8](repeating: 0, count: 4)
    while true {
        let whole = header.withUnsafeMutableBytes { readExactly(vm, $0, 4) }
        guard whole, let length = parseFrameLength(header) else { break }
        if length == 0 { shutdown(mac, SHUT_WR); return }
        let carried = buffer.withUnsafeMutableBytes { readExactly(vm, $0, length) && writeAll(mac, UnsafeRawBufferPointer(rebasing: $0[0..<length])) }
        if !carried { break }
    }
    shutdown(mac, SHUT_RDWR)
}

/// The Mac's socket's bytes to the guest as frames, and their end as the empty frame.
func toGuest(_ mac: Int32, to vm: Int32) {
    var buffer = [UInt8](repeating: 0, count: 4 + 256 * 1024)
    while true {
        let got = buffer.withUnsafeMutableBytes { read(mac, $0.baseAddress! + 4, $0.count - 4) }
        if got < 0 && errno == EINTR { continue }
        let length = max(got, 0)
        buffer.replaceSubrange(0..<4, with: frameHeader(length))
        let sent = buffer.withUnsafeBytes { writeAll(vm, UnsafeRawBufferPointer(rebasing: $0[0..<(4 + length)])) }
        if !sent { shutdown(mac, SHUT_RDWR); return }
        if length == 0 { return }
    }
}

/// One connection from the agent, served on a thread of its own.
final class LoopbackCarry {
    let connection: VZVirtioSocketConnection

    init(_ connection: VZVirtioSocketConnection) { self.connection = connection }

    /// The request's bytes: its version, then as many more as that version's request has.
    func readRequest() -> [UInt8]? {
        let fd = connection.fileDescriptor
        var version = [UInt8](repeating: 0, count: 1)
        guard version.withUnsafeMutableBytes({ readExactly(fd, $0, 1) }), let length = hostRequestLength(version[0]) else {
            return nil
        }
        var rest = [UInt8](repeating: 0, count: length - 1)
        guard rest.withUnsafeMutableBytes({ readExactly(fd, $0, length - 1) }) else { return nil }
        return version + rest
    }

    func answer(_ byte: UInt8) -> Bool {
        var byte = byte
        return write(connection.fileDescriptor, &byte, 1) == 1
    }

    func serve(admitted: Bool) {
        defer { DispatchQueue.main.async { self.connection.close(); hostLoopback.ended(self) } }
        guard let bytes = readRequest(), let request = parseHostRequest(bytes) else { return }
        guard admitted else { _ = answer(hostLoopbackFailed); return }
        if request.udp { return serveUDP(request, on: connection.fileDescriptor) { self.answer($0) } }
        let (dialled, refused) = dialHost(request)
        guard let mac = dialled else { _ = answer(refused ? hostLoopbackRefused : hostLoopbackFailed); return }
        defer { close(mac) }
        guard answer(hostLoopbackConnected) else { return }
        let vm = connection.fileDescriptor
        let done = DispatchSemaphore(value: 0)
        let upward = Thread { fromGuest(vm, to: mac); done.signal() }
        upward.stackSize = 512 * 1024
        upward.start()
        toGuest(mac, to: vm)
        done.wait()
    }
}

/// The listener on the VM's socket device; the connections it took stay here (on the main queue) while they live.
final class HostLoopback: NSObject, VZVirtioSocketListenerDelegate {
    let listener = VZVirtioSocketListener()
    var connections: [LoopbackCarry] = []

    func listener(_ listener: VZVirtioSocketListener, shouldAcceptNewConnection connection: VZVirtioSocketConnection,
                  from socketDevice: VZVirtioSocketDevice) -> Bool {
        let carry = LoopbackCarry(connection)
        let admitted = connections.count < hostLoopbackMost
        connections.append(carry)
        let thread = Thread { carry.serve(admitted: admitted) }
        thread.stackSize = 512 * 1024
        thread.start()
        return true
    }

    func ended(_ carry: LoopbackCarry) { connections.removeAll { $0 === carry } }
}

let hostLoopback = HostLoopback()

/// Starts carrying the VM's connections to the Mac's loopback: called before the VM starts, on the main queue.
func serveHostLoopback(_ vm: VZVirtualMachine) {
    guard let device = vm.socketDevices.first as? VZVirtioSocketDevice else { return }
    hostLoopback.listener.delegate = hostLoopback
    device.setSocketListener(hostLoopback.listener, forPort: hostLoopbackPort)
}
