// The VM's names, resolved on the Mac (decision 0017). The agent in the VM connects to vsock port 10243 and sends
// questions (`dnsquestion.swift`); each is asked of the Mac's own resolver with libresolv's `dns_query`, which
// follows the system's DNS configuration (split DNS, a VPN's domains, /etc/resolver, search domains) and gives the
// whole answer as the wire has it, any record type, its TTLs kept. Each answer goes back with the question's tag.
// `dns_query` leaves the header's flags as the question's (01 00: not marked as a response); the agent marks it
// (`doze-guest`'s `hostdns.rs`), as it puts its own id in, so this helper sends what the resolver gave.
//
// A question the resolver has not answered within `hostDNSDeadline` is answered SERVFAIL; its late answer is
// dropped. Questions are asked at once and answered in any order. A frame that is not a question ends the
// connection; the agent makes another.

import Foundation
import Virtualization

let hostDNSPort: UInt32 = 10243
let hostDNSDeadline: TimeInterval = 4

/// Asks the Mac's resolver: the whole answer, or one with no records and the resolver's reason.
func resolveOnMac(_ q: HostQuestion) -> [UInt8] {
    guard let handle = dns_open(nil) else { return emptyAnswer(q, rcode: 2) }
    defer { dns_free(handle) }
    var buffer = [UInt8](repeating: 0, count: 65535)
    var from = sockaddr_storage()
    var fromLength = UInt32(MemoryLayout<sockaddr_storage>.size)
    let got = buffer.withUnsafeMutableBytes { raw -> Int32 in
        withUnsafeMutablePointer(to: &from) { address in
            address.withMemoryRebound(to: sockaddr.self, capacity: 1) { sa in
                dns_query(handle, q.name, UInt32(q.klass), UInt32(q.type),
                          raw.baseAddress?.assumingMemoryBound(to: CChar.self), UInt32(raw.count), sa, &fromLength)
            }
        }
    }
    if got >= 12 && Int(got) <= buffer.count { return Array(buffer[0..<Int(got)]) }
    switch doze_h_errno() {
    case HOST_NOT_FOUND: return emptyAnswer(q, rcode: 3)
    case NO_DATA: return emptyAnswer(q, rcode: 0)
    default: return emptyAnswer(q, rcode: 2)
    }
}

/// One connection from the agent: questions read on a thread of its own, answers written one at a time.
final class HostDNSConnection {
    let connection: VZVirtioSocketConnection
    let writes = DispatchQueue(label: "host-dns-writes")

    init(_ connection: VZVirtioSocketConnection) { self.connection = connection }

    func readExactly(_ count: Int) -> [UInt8]? {
        var out = [UInt8](repeating: 0, count: count)
        var have = 0
        while have < count {
            let got = out.withUnsafeMutableBytes { read(connection.fileDescriptor, $0.baseAddress! + have, count - have) }
            if got <= 0 { return nil }
            have += got
        }
        return out
    }

    func send(_ frame: [UInt8]) {
        writes.async {
            var sent = 0
            while sent < frame.count {
                let wrote = frame.withUnsafeBytes { write(self.connection.fileDescriptor, $0.baseAddress! + sent, frame.count - sent) }
                if wrote <= 0 { return }
                sent += wrote
            }
        }
    }

    /// Answers once: the resolver's answer or, at the deadline, SERVFAIL.
    func answer(_ q: HostQuestion) {
        let once = NSLock()
        var done = false
        func finish(_ message: [UInt8]) {
            once.lock(); defer { once.unlock() }
            if done { return }
            done = true
            if let frame = answerFrame(tag: q.tag, message: message) { send(frame) }
        }
        DispatchQueue.global(qos: .userInitiated).async { finish(resolveOnMac(q)) }
        DispatchQueue.global().asyncAfter(deadline: .now() + hostDNSDeadline) { finish(emptyAnswer(q, rcode: 2)) }
    }

    func serve() {
        while let length = readExactly(2) {
            let count = Int(length[0]) << 8 | Int(length[1])
            guard count <= 6 + hostDNSMostName, let body = readExactly(count), let q = parseHostQuestion(body) else { break }
            answer(q)
        }
        writes.sync {}
        DispatchQueue.main.async { self.connection.close(); hostDNS.connections.removeAll { $0 === self } }
    }
}

/// The listener on the VM's socket device; the connections it took stay here (on the main queue) while they live.
final class HostDNS: NSObject, VZVirtioSocketListenerDelegate {
    let listener = VZVirtioSocketListener()
    var connections: [HostDNSConnection] = []

    func listener(_ listener: VZVirtioSocketListener, shouldAcceptNewConnection connection: VZVirtioSocketConnection,
                  from socketDevice: VZVirtioSocketDevice) -> Bool {
        let served = HostDNSConnection(connection)
        connections.append(served)
        Thread.detachNewThread { served.serve() }
        return true
    }
}

let hostDNS = HostDNS()

/// Starts answering the VM's names: called before the VM starts, on the main queue.
func serveHostDNS(_ vm: VZVirtualMachine) {
    guard let device = vm.socketDevices.first as? VZVirtioSocketDevice else { return }
    hostDNS.listener.delegate = hostDNS
    device.setSocketListener(hostDNS.listener, forPort: hostDNSPort)
}
