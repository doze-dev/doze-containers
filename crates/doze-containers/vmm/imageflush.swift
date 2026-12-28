// The flushes of the data disk's image that this process makes itself, beside those the guest asks the framework for.
//
// The guest's flush (a container's fsync) is macOS's fsync of the image, unless the engine's setting says `--flush full`.
// macOS has the data then, and hands it to the drive: it survives the end of the container, of the VM, of this process
// and of the engine. The drive's own cache does not survive a power cut. So while the guest writes:
//
//   - 20 ms after a write, F_BARRIERFSYNC: the drive has the data, and puts it on its medium before what comes after.
//     It also means less to wait for when the guest flushes. DOZE_VMM_EARLY_FLUSH=start only starts the write-out
//     (F_FLUSH_DATA), and =none does neither, to measure them.
//   - 500 ms after a write, F_FULLFSYNC: it is on the medium. Not with `--flush full`, where the guest's own flush is one.
//
// Woken by the image's write events only: nothing runs while the disk is idle. One F_FULLFSYNC more is made before a trim
// (port 10245), before the Mac sleeps (`macsleep.swift`) and before this process ends.

import Foundation
import Virtualization

/// The guest connects to this vsock port before it trims, and reads one byte: 0 when all that it wrote before is on the
/// medium. A block given back to the Mac is gone at once; with the change that freed it only in the drive's cache, a
/// power cut would bring the file back without its contents.
let imageFlushPort: UInt32 = 10245

/// What a flush of the guest's does, by the engine's `--flush`.
func guestFlush(_ setting: String?) -> VZDiskImageSynchronizationMode { setting == "full" ? .full : .fsync }

final class ImageFlush: NSObject, VZVirtioSocketListenerDelegate {
    private let image: Int32
    /// Asks macOS for a flush by its `fcntl` command, and gives the error or 0.
    private let ask: (Int32, Int32) -> Int32
    /// The two clocks run here.
    private let clocks = DispatchQueue(label: "data-disk-clocks", qos: .utility)
    private let early = DispatchQueue(label: "data-disk-early-flush", qos: .utility)
    /// Every F_FULLFSYNC of this process is made here: one at a time.
    private let full = DispatchQueue(label: "data-disk-full-flush", qos: .userInitiated)
    private var source: DispatchSourceFileSystemObject?
    private let listener = VZVirtioSocketListener()
    private let state = NSCondition()
    private var failure: String?
    private var lastUntil: Date?
    /// Full flushes asked for and not ended.
    private var underway = 0

    init?(image path: String, guest: VZDiskImageSynchronizationMode,
          ask: @escaping (Int32, Int32) -> Int32 = { fcntl($0, $1) == 0 ? 0 : errno }) {
        image = open(path, O_RDONLY | O_CLOEXEC)
        self.ask = ask
        if image < 0 { return nil }
        super.init()
        var told: [FlushClock] = []
        let after = { (ms: Int, then: @escaping () -> Void) in
            self.clocks.asyncAfter(deadline: .now() + .milliseconds(ms), execute: then)
        }
        let how = ProcessInfo.processInfo.environment["DOZE_VMM_EARLY_FLUSH"] ?? "barrier"
        if how != "none" {
            told.append(FlushClock(withinMs: 20, after: after, flush: { done in
                self.early.async {
                    var error = how == "barrier" ? ask(self.image, F_BARRIERFSYNC) : ENOTSUP
                    // A volume without barriers gets the start of a write-out, which promises nothing. Any other error is
                    // the drive's: macOS may give it only once, so the full flush that follows may not meet it.
                    if [ENOTSUP, ENOTTY, EINVAL].contains(error) {
                        _ = ask(self.image, F_FLUSH_DATA)
                        error = 0
                    }
                    self.clocks.async { done(error) }
                }
            }, failed: say))
        }
        if guest != .full {
            told.append(FlushClock(withinMs: 500, after: after, flush: { done in
                self.begin { error in self.clocks.async { done(error) } }
            }, failed: say))
        }
        let source = DispatchSource.makeFileSystemObjectSource(fileDescriptor: image, eventMask: [.write, .extend], queue: clocks)
        source.setEventHandler { for clock in told { clock.wrote() } }
        source.resume()
        self.source = source
    }

    private func fullFlush() -> Int32 { ask(image, F_FULLFSYNC) }

    private func say(_ error: Int32) {
        let why = String(cString: strerror(error))
        state.lock()
        let new = failure != why
        failure = why
        state.broadcast()
        state.unlock()
        if new { log("a flush of the data disk's image failed: \(why). The latest writes may not survive a power cut") }
    }

    private func begin(_ done: @escaping (Int32) -> Void) {
        count(1)
        full.async {
            let error = self.fullFlush()
            self.count(-1)
            done(error)
        }
    }

    private func count(_ change: Int) {
        state.lock()
        underway += change
        state.unlock()
    }

    /// Whether a full flush of this process's own runs.
    var isRunning: Bool {
        state.lock()
        defer { state.unlock() }
        return underway > 0
    }

    /// One now, not waited for: `isRunning` says when it has ended.
    func start(then: @escaping () -> Void = {}) {
        begin { error in
            if error != 0 { self.say(error) }
            then()
        }
    }

    /// Now, and waited for: whether it worked.
    private func now() -> Bool {
        let error = full.sync { fullFlush() }
        if error != 0 { say(error) }
        return error == 0
    }

    /// The last thing before this process ends.
    func last() {
        state.lock()
        lastUntil = Date().addingTimeInterval(30)
        state.unlock()
        // The moment is for the thread that tells the daemon.
        if !now() { usleep(100_000) }
    }

    /// Whether the last flush runs (the daemon then waits for this process), for 30 s at the most: a drive that does not
    /// answer by then will not.
    var isLast: Bool {
        state.lock()
        defer { state.unlock() }
        return lastUntil.map { Date() < $0 } ?? false
    }

    /// Waits until a full flush has failed, and says why. For good, if none does.
    func waitForFailure() -> String {
        state.lock()
        defer { state.unlock() }
        while true {
            if let why = failure { return why }
            state.wait()
        }
    }

    /// Listens for the guest: called before the VM starts, on the main queue.
    func serve(_ vm: VZVirtualMachine) {
        guard let device = vm.socketDevices.first as? VZVirtioSocketDevice else { return }
        listener.delegate = self
        device.setSocketListener(listener, forPort: imageFlushPort)
    }

    func listener(_ listener: VZVirtioSocketListener, shouldAcceptNewConnection connection: VZVirtioSocketConnection,
                  from socketDevice: VZVirtioSocketDevice) -> Bool {
        Thread.detachNewThread {
            var answer: UInt8 = self.now() ? 0 : 1
            _ = write(connection.fileDescriptor, &answer, 1)
            // The guest closes once it has read it.
            _ = readWaiting(connection.fileDescriptor, &answer, 1)
            DispatchQueue.main.async { connection.close() }
        }
        return true
    }
}
