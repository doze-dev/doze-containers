// When the writes to the data disk's image are flushed: some time after the first one that no flush covers yet, and never
// two flushes at once. It holds no clock and flushes nothing itself, so a test drives it with its own.

final class FlushClock {
    /// How long a write waits for its flush at the most.
    let withinMs: Int
    private let after: (Int, @escaping () -> Void) -> Void
    /// Starts a flush, and calls back with its error (`errno`), or 0. Not waited for.
    private let flush: (@escaping (Int32) -> Void) -> Void
    private let failed: (Int32) -> Void
    private var waiting = false
    private var running = false
    private var again = false

    /// Everything, `flush`'s call back too, is called on one queue.
    init(withinMs: Int, after: @escaping (Int, @escaping () -> Void) -> Void,
         flush: @escaping (@escaping (Int32) -> Void) -> Void, failed: @escaping (Int32) -> Void) {
        self.withinMs = withinMs
        self.after = after
        self.flush = flush
        self.failed = failed
    }

    /// The image was written to. One that comes while a flush runs may not be in it, so it starts a new wait.
    func wrote() {
        if waiting { return }
        waiting = true
        after(withinMs) {
            self.waiting = false
            self.begin()
        }
    }

    private func begin() {
        if running { again = true; return }
        running = true
        flush { error in
            self.running = false
            // Said, and not tried again: macOS may have dropped what it could not write, and a second flush would
            // answer "done" without it.
            if error != 0 { self.failed(error) }
            if self.again {
                self.again = false
                self.begin()
            }
        }
    }
}
