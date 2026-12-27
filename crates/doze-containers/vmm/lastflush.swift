// How long a guest that is powering off is waited for once its grace is over: while it writes to the data disk. What it
// writes then is what containers wrote and nobody flushed, and it takes as long as there is much of it.

import Foundation

struct FlushWait {
    /// No write for this long, and the guest is taken to hang.
    static let quietMs = 5000
    /// The end of the wait whatever the guest does. All that a guest can hold in memory is written in much less.
    static let longestMs = 600_000

    let image: String
    private(set) var quiet = 0
    private var waited = 0
    private var last: timespec

    init(image: String) {
        self.image = image
        last = FlushWait.writtenAt(image)
    }

    private static func writtenAt(_ image: String) -> timespec {
        var info = stat()
        return stat(image, &info) == 0 ? info.st_mtimespec : timespec()
    }

    /// A look, `ms` after the one before: whether the wait goes on.
    mutating func goesOn(after ms: Int) -> Bool {
        let now = FlushWait.writtenAt(image)
        quiet = now.tv_sec == last.tv_sec && now.tv_nsec == last.tv_nsec ? quiet + ms : 0
        waited += ms
        last = now
        return quiet < FlushWait.quietMs && waited < FlushWait.longestMs
    }
}
