// Fuzzing of the helper's parsers of the agent's bytes for the Mac's loopback (`vmm/hostlooprequest.swift`, the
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

func check(_ bytes: [UInt8]) {
    checkFrame(bytes)
    guard let port = parseLoopbackRequest(bytes) else { return }
    precondition(bytes.count == hostLoopbackRequestLength, "accepted \(bytes.count) bytes")
    precondition(bytes[0] == hostLoopbackVersion, "accepted version \(bytes[0])")
    precondition(port != 0, "accepted port 0")
    precondition(port == UInt16(bytes[1]) << 8 | UInt16(bytes[2]), "the port is not the bytes' (big-endian)")
}

@main
struct Fuzz {
    static func main() {
        let runs = Int(CommandLine.arguments.dropFirst().first ?? "") ?? 1_000_000
        var rng = SplitMix(state: 0x5EED_100B)
        let valid: [UInt8] = [hostLoopbackVersion, 0x1f, 0x90]
        for _ in 0..<runs {
            var body: [UInt8]
            if rng.below(2) == 0 {
                body = (0..<rng.below(8)).map { _ in rng.byte() }
            } else {
                body = valid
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
                let parsed = parseLoopbackRequest(bytes)
                precondition((parsed != nil) == (version == 1 && port != 0), "request \(bytes)")
                check(bytes)
            }
        }
        // Every frame length there may be goes round; one past the most is refused.
        for length in 0...hostLoopbackMostFrame {
            precondition(parseFrameLength(frameHeader(length)) == length, "frame of \(length)")
        }
        precondition(parseFrameLength(frameHeader(hostLoopbackMostFrame + 1)) == nil, "a frame over the most")
        print("fuzz_host_loopback: \(runs) runs and every 3-byte request, no failure")
    }
}
