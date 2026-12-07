// Fuzzing of the helper's parser of the VM's DNS questions (`vmm/dnsquestion.swift`, `// fuzz:parser
// fuzz_host_dns`). Xcode's Swift has no libFuzzer (`-sanitize=fuzzer` is refused for macOS), so this is a fuzzer of
// its own: millions of random bodies and mutations of valid ones, every result checked; a trap (an index out of
// range, an overflow) ends the run with a non-zero status, as libFuzzer would. Run it:
//
//   cd crates/doze-containers && xcrun swiftc -O -parse-as-library fuzz/fuzz_targets/fuzz_host_dns.swift \
//     vmm/dnsquestion.swift -o "$TMPDIR/fuzz_host_dns" && "$TMPDIR/fuzz_host_dns" 2000000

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

func check(_ body: [UInt8]) {
    guard let q = parseHostQuestion(body) else { return }
    precondition(body.count >= 6 && body.count <= 6 + hostDNSMostName, "accepted a body of \(body.count) bytes")
    precondition(q.name.utf8.allSatisfy { $0 >= 0x21 && $0 <= 0x7e }, "accepted a name that is not printable")
    precondition(q.name.utf8.count == body.count - 6, "the name is not the rest of the body")
    let empty = emptyAnswer(q, rcode: 3)
    precondition(empty.count >= 12 && empty[3] & 0x0f == 3, "an empty answer without its rcode")
    precondition(answerFrame(tag: q.tag, message: empty)?.count == empty.count + 4, "a frame of the wrong length")
}

@main
struct Fuzz {
    static func main() {
        let runs = Int(CommandLine.arguments.dropFirst().first ?? "") ?? 1_000_000
        var rng = SplitMix(state: 0x5EED_D0E5)
        let valid: [UInt8] = [0, 7, 0, 1, 0, 1] + Array("registry-1.docker.io".utf8)
        for _ in 0..<runs {
            var body: [UInt8]
            if rng.below(2) == 0 {
                body = (0..<rng.below(300)).map { _ in rng.byte() }
            } else {
                body = valid
                for _ in 0..<(1 + rng.below(4)) {
                    switch rng.below(3) {
                    case 0 where !body.isEmpty: body[rng.below(body.count)] = rng.byte()
                    case 1: body.insert(rng.byte(), at: rng.below(body.count + 1))
                    default: if !body.isEmpty { body.remove(at: rng.below(body.count)) }
                    }
                }
            }
            check(body)
        }
        // Every name a question can carry goes round: parsed as sent, and its empty answer is well formed.
        for length in 0...hostDNSMostName {
            let name = (0..<length).map { _ in UInt8(0x21 + rng.below(0x5e)) }
            let body: [UInt8] = [0, 1, 0, 28, 0, 1] + name
            precondition(parseHostQuestion(body)?.name == String(decoding: name, as: UTF8.self), "name of \(length)")
            check(body)
        }
        print("fuzz_host_dns: \(runs) runs, no failure")
    }
}
