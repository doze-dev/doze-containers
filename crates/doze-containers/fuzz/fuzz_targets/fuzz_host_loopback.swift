// Fuzzing of the helper's parsers of the agent's bytes for the Mac's loopback and the doze zone's block (`vmm/hostlooprequest.swift`, the
// request and the frames' headers, `// fuzz:parser fuzz_host_loopback`). Xcode's Swift has no libFuzzer, so, as
// `fuzz_host_dns.swift`, this is a fuzzer of its own: random bodies and mutations of valid ones, every result
// checked, then every request and every frame length there is; a trap ends the run with a non-zero status. Run it:
//
//   cd crates/doze-containers && xcrun swiftc -O -parse-as-library fuzz/fuzz_targets/fuzz_host_loopback.swift \
//     vmm/hostlooprequest.swift -o "$TMPDIR/fuzz_host_loopback" && "$TMPDIR/fuzz_host_loopback" 2000000

struct SplitMix {
    var state: UInt64
    mutating func next() -> UInt64 {
        state &+= 0x9E37_79B9_7F4A_7C15
        var z = state
        z = (z ^ (z >> 30)) &* 0xBF58_476D_1CE4_E5B9
        z = (z ^ (z >> 27)) &* 0x94D0_49BB_1331_11EB
        return z ^ (z >> 31)
    }
    mutating func below(_ n: Int) -> Int { Int(next() % UInt64(max(n, 1))) }
    mutating func byte() -> UInt8 { UInt8(truncatingIfNeeded: next()) }
}

func checkFrame(_ bytes: [UInt8]) {
    guard let length = parseFrameLength(bytes) else { return }
    precondition(bytes.count == 4, "accepted a header of \(bytes.count) bytes")
    precondition(length >= 0 && length <= hostLoopbackMostFrame, "accepted a frame of \(length) bytes")
    precondition(frameHeader(length) == bytes, "a header that does not go round")
}

func checkDatagram(_ bytes: [UInt8]) {
    guard let length = parseDatagramLength(bytes) else { return }
    precondition(bytes.count == 2, "accepted a datagram header of \(bytes.count) bytes")
    precondition(length >= 0 && length <= hostDatagramMost, "accepted a datagram of \(length) bytes")
    precondition(datagramHeader(length) == bytes, "a datagram header that does not go round")
}

func check(_ bytes: [UInt8]) {
    checkFrame(bytes)
    checkDatagram(bytes)
    guard let request = parseHostRequest(bytes) else { return }
    precondition(bytes.count == hostRequestLength(bytes[0]), "accepted \(bytes.count) bytes")
    let n = bytes.count
    precondition(request.port != 0, "accepted port 0")
    precondition(request.port == UInt16(bytes[n - 2]) << 8 | UInt16(bytes[n - 1]), "the port is not the bytes' (big-endian)")
    if bytes[0] == hostLoopbackVersion {
        precondition(request.address == nil && !request.udp, "a loopback request with an address, or by UDP")
    } else if bytes[0] == hostUDPVersion {
        precondition(request.udp && bytes[1] == hostUDPProtocol, "a UDP request not for UDP")
        let address = bytes[2..<6].reduce(UInt32(0)) { $0 << 8 | UInt32($1) }
        if address == 0 {
            precondition(request.address == nil, "a UDP request for 0.0.0.0 that is not the loopback")
        } else {
            precondition(request.address == address && inHostZone(address), "a UDP request outside the zone's block")
        }
    } else {
        precondition(!request.udp, "a TCP request by UDP")
        precondition(bytes[0] == hostZoneVersion, "accepted version \(bytes[0])")
        let address = request.address ?? 0
        precondition(inHostZone(address), "accepted \(address), outside the zone's block")
        precondition(address == bytes[1..<5].reduce(UInt32(0)) { $0 << 8 | UInt32($1) }, "the address is not the bytes'")
        precondition(address >> 24 == 198 && (address >> 16) & 0xff == 19 && (address >> 8) & 0xff < 128, "not 198.19.0.0/17")
    }
}

@main
struct Fuzz {
    static func main() {
        let runs = Int(CommandLine.arguments.dropFirst().first ?? "") ?? 1_000_000
        var rng = SplitMix(state: 0x5EED_100B)
        let valids: [[UInt8]] = [[hostLoopbackVersion, 0x1f, 0x90], [hostZoneVersion, 198, 19, 83, 116, 0x01, 0xbb],
                                [hostUDPVersion, hostUDPProtocol, 198, 19, 83, 116, 0x23, 0x28],
                                [hostUDPVersion, hostUDPProtocol, 0, 0, 0, 0, 0xba, 0xc3]]
        for _ in 0..<runs {
            var body: [UInt8]
            if rng.below(2) == 0 {
                body = (0..<rng.below(10)).map { _ in rng.byte() }
            } else {
                body = valids[rng.below(valids.count)]
                for _ in 0..<(1 + rng.below(3)) {
                    switch rng.below(3) {
                    case 0 where !body.isEmpty: body[rng.below(body.count)] = rng.byte()
                    case 1: body.insert(rng.byte(), at: rng.below(body.count + 1))
                    default: if !body.isEmpty { body.remove(at: rng.below(body.count)) }
                    }
                }
            }
            check(body)
        }
        // Every 3-byte request there is: accepted exactly when it is version 1 and a port that is not 0.
        for version in 0...255 {
            for port in 0...65535 {
                let bytes: [UInt8] = [UInt8(version), UInt8(port >> 8), UInt8(port & 0xff)]
                let parsed = parseHostRequest(bytes)
                precondition((parsed != nil) == (version == 1 && port != 0), "request \(bytes)")
                check(bytes)
            }
        }
        // Every zone request over 198.18 to 198.20's third octets, at the edges of each fourth and port: accepted
        // exactly when the address is in 198.19.0.0/17 and the port is not 0.
        for second in [18, 19, 20] {
            for third in 0...255 {
                for fourth in [0, 1, 254, 255] {
                    for port in [0, 1, 443, 65535] {
                        let bytes: [UInt8] = [hostZoneVersion, 198, UInt8(second), UInt8(third), UInt8(fourth),
                                              UInt8(port >> 8), UInt8(port & 0xff)]
                        let parsed = parseHostRequest(bytes)
                        precondition((parsed != nil) == (second == 19 && third < 128 && port != 0), "request \(bytes)")
                        check(bytes)
                    }
                }
            }
        }
        // Every UDP request over 198.18 to 198.20's third octets at the edges of each fourth and port, every protocol
        // byte, and the loopback: accepted exactly when it is UDP, the port is not 0, and the address is 0.0.0.0 or in
        // 198.19.0.0/17.
        for proto in 0...255 {
            for (second, third) in [(19, 0), (19, 127), (19, 128), (18, 5), (20, 5)] {
                for port in [0, 1, 9000, 65535] {
                    let bytes: [UInt8] = [hostUDPVersion, UInt8(proto), 198, UInt8(second), UInt8(third), 1,
                                          UInt8(port >> 8), UInt8(port & 0xff)]
                    let parsed = parseHostRequest(bytes)
                    precondition((parsed != nil) == (proto == 17 && second == 19 && third < 128 && port != 0), "request \(bytes)")
                    check(bytes)
                    let loopback: [UInt8] = [hostUDPVersion, UInt8(proto), 0, 0, 0, 0, UInt8(port >> 8), UInt8(port & 0xff)]
                    precondition((parseHostRequest(loopback) != nil) == (proto == 17 && port != 0), "request \(loopback)")
                    check(loopback)
                }
            }
        }
        // Every 2-byte datagram header there is: accepted exactly up to the most, and each goes round.
        for length in 0...65535 {
            let header: [UInt8] = [UInt8(length >> 8), UInt8(length & 0xff)]
            precondition((parseDatagramLength(header) != nil) == (length <= hostDatagramMost), "datagram of \(length)")
            check(header)
        }
        // Every frame length there may be goes round; one past the most is refused.
        for length in 0...hostLoopbackMostFrame {
            precondition(parseFrameLength(frameHeader(length)) == length, "frame of \(length)")
        }
        precondition(parseFrameLength(frameHeader(hostLoopbackMostFrame + 1)) == nil, "a frame over the most")
        print("fuzz_host_loopback: \(runs) runs, every 3-byte request, the zone's edges, every UDP protocol byte and datagram header, no failure")
    }
}
