// Before the Mac sleeps, what the guest wrote goes to the drive's medium. The clocks of `imageflush.swift` stand still in
// sleep: a write of the moment before it would wait for its full flush until the Mac is awake again, and a battery that runs
// out meanwhile is a power cut.

import Foundation
import IOKit.pwr_mgt

final class BeforeSleep {
    // The two messages that wait for an answer. They are macros of `IOMessage.h`, which Swift does not see.
    static let maySleep: UInt32 = 0xE000_0270
    static let willSleep: UInt32 = 0xE000_0280

    private let flush: (@escaping () -> Void) -> Void
    private var allow: (Int) -> Void = { _ in }
    private var port: IONotificationPortRef?
    private var notifier: io_object_t = 0

    /// `flush` calls back when it has ended. The Mac waits for that, for 30 s at the most.
    init(flush: @escaping (@escaping () -> Void) -> Void) { self.flush = flush }

    /// Hears of it from now on, for good: whether macOS lets it.
    func listen() -> Bool {
        let own = Unmanaged.passRetained(self)
        let root = IORegisterForSystemPower(own.toOpaque(), &port, { own, _, message, id in
            Unmanaged<BeforeSleep>.fromOpaque(own!).takeUnretainedValue().hear(message, Int(bitPattern: id))
        }, &notifier)
        guard root != 0, let port = port else { own.release(); return false }
        allow = { IOAllowPowerChange(root, $0) }
        IONotificationPortSetDispatchQueue(port, DispatchQueue(label: "mac-sleep", qos: .userInitiated))
        return true
    }

    /// A message of macOS's, and the test's way in with an `allow` of its own.
    func hear(_ message: UInt32, _ id: Int, allow own: ((Int) -> Void)? = nil) {
        let allow = own ?? self.allow
        switch message {
        case BeforeSleep.maySleep: allow(id)
        case BeforeSleep.willSleep: flush { allow(id) }
        default: break
        }
    }
}
