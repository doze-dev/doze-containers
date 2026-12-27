// How long a guest that is powering off is waited for once its grace is over: while it writes to the data disk. What it
// writes then is what containers wrote and nobody flushed, and it takes as long as there is much of it.

import Foundation

struct FlushWait {
    enum Look { case goOn, flush, over }

    /// No write for this long, and the guest is taken to hang.
    static let quietMs = 5000
    /// What the guest gets once this process's own flush has ended: its flush ends no later, and it then has to go on.
    static let afterFlushMs = 1000
    /// The end of the wait whatever the guest does. All that a guest can hold in memory is written in much less.
    static let longestMs = 600_000

    let image: String
    private(set) var quiet = 0
    private var waited = 0
    private var asked = false
    private var last: timespec

    init(image: String) {
        self.image = image
        last = FlushWait.writtenAt(image)
    }

    private static func writtenAt(_ image: String) -> timespec {
        var info = stat()
        return stat(image, &info) == 0 ? info.st_mtimespec : timespec()
    }

    /// A look, `ms` after the one before; `flushing`: whether a full flush of this process's own runs.
    ///
    /// No write is no proof that the guest hangs: while a drive puts on its medium what it was given, which takes a slow
    /// one long, the guest waits for its flush and the image does not change. So before the guest is given up
    /// this process makes a full flush too (`flush`), which ends after the guest's, and the guest has a second more to go on.
    mutating func look(after ms: Int, flushing: Bool) -> Look {
        let now = FlushWait.writtenAt(image)
        let wrote = now.tv_sec != last.tv_sec || now.tv_nsec != last.tv_nsec
        last = now
        waited += ms
        if waited >= FlushWait.longestMs { return .over }
        if wrote {
            quiet = 0
            asked = false
        } else if !flushing {
            quiet += ms
        }
        if flushing || quiet < FlushWait.quietMs { return .goOn }
        if asked { return quiet < FlushWait.quietMs + FlushWait.afterFlushMs ? .goOn : .over }
        asked = true
        return .flush
    }
}
