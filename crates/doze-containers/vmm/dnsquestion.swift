// A question the VM's agent sends the helper for the Mac's resolver to answer (`dns.swift`), and the answer the
// helper makes when the resolver gives none. Pure: no I/O, so that it is fuzzed on its own
// (`fuzz/fuzz_targets/fuzz_host_dns.swift`).
//
// A question, after its 2-byte big-endian length: tag (2), type (2), class (2), then the name, dotted, in printable
// ASCII (0x21 to 0x7e), at most 253 bytes. Anything else is not a question: the connection is ended.

/// The longest name in a question.
let hostDNSMostName = 253

struct HostQuestion: Equatable {
    let tag: UInt16
    let type: UInt16
    let klass: UInt16
    let name: String
}

func be16(_ bytes: ArraySlice<UInt8>, _ at: Int) -> UInt16? {
    guard at >= bytes.startIndex, at + 1 < bytes.endIndex else { return nil }
    return UInt16(bytes[at]) << 8 | UInt16(bytes[at + 1])
}

// fuzz:parser fuzz_host_dns
/// A question from its body (the bytes after the length), or nil.
func parseHostQuestion(_ body: [UInt8]) -> HostQuestion? {
    guard body.count >= 6, body.count <= 6 + hostDNSMostName else { return nil }
    let all = body[...]
    guard let tag = be16(all, 0), let type = be16(all, 2), let klass = be16(all, 4) else { return nil }
    let name = all.dropFirst(6)
    guard name.allSatisfy({ $0 >= 0x21 && $0 <= 0x7e }) else { return nil }
    return HostQuestion(tag: tag, type: type, klass: klass, name: String(decoding: name, as: UTF8.self))
}

/// The name in DNS's wire form, or nil for one that has no such form (an empty label, a label over 63 bytes).
func wireName(_ name: String) -> [UInt8]? {
    var out: [UInt8] = []
    let trimmed = name.hasSuffix(".") ? String(name.dropLast()) : name
    if !trimmed.isEmpty {
        for label in trimmed.split(separator: ".", omittingEmptySubsequences: false) {
            let bytes = Array(label.utf8)
            guard !bytes.isEmpty, bytes.count <= 63 else { return nil }
            out.append(UInt8(bytes.count))
            out.append(contentsOf: bytes)
        }
    }
    out.append(0)
    return out
}

/// A whole answer with no records: the question echoed and `rcode` (0 no data, 2 SERVFAIL, 3 NXDOMAIN).
func emptyAnswer(_ q: HostQuestion, rcode: UInt8) -> [UInt8] {
    let name = wireName(q.name)
    // QR, RD and RA; the id is the agent's to set.
    var out: [UInt8] = [0, 0, 0x81, 0x80 | (rcode & 0x0f), 0, name == nil ? 0 : 1, 0, 0, 0, 0, 0, 0]
    if let name = name {
        out.append(contentsOf: name)
        out.append(contentsOf: [UInt8(q.type >> 8), UInt8(q.type & 0xff), UInt8(q.klass >> 8), UInt8(q.klass & 0xff)])
    }
    return out
}

/// An answer as the helper frames it: its length (2), the question's tag (2), the message; nil for one too long.
func answerFrame(tag: UInt16, message: [UInt8]) -> [UInt8]? {
    let body = 2 + message.count
    guard body <= 0xffff else { return nil }
    return [UInt8(body >> 8), UInt8(body & 0xff), UInt8(tag >> 8), UInt8(tag & 0xff)] + message
}
