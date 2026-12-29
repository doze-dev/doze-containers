// The folders the bind device shows: what macOS is told of each, and which cannot be shown.
//
// macOS takes the whole set or nothing, and does not say which: with one folder in it that is gone, is a file or may
// not be read, the device goes on showing the set before. So a folder that was deleted on the Mac kept every other new
// one out. A folder that is shown already cannot be left out either: a container may be writing to files it has open in
// it. What macOS looks at again each time is only that the path leads to a folder; what the device shows under a
// name stays the folder that was there first. So macOS is given a link of the helper's own in place of each path, and
// the link of a folder that is gone is turned to an empty folder.

import Foundation

/// A request that was not carried out, and why.
struct Refused: Error { let why: String }

/// Why the folder at `path` cannot be shown; nil if it can, as far as that can be told without opening it or asking
/// `access`. Of a folder such as Documents those ask macOS's privacy rules, and macOS asks the person: that is for when a
/// container reads there.
func unshowable(_ path: String) -> String? {
    var found = stat()
    if stat(path, &found) == 0 {
        if found.st_mode & S_IFMT != S_IFDIR { errno = ENOTDIR } else if found.st_uid == geteuid() && found.st_mode & S_IRUSR == 0 { errno = EACCES } else { return nil }
    }
    return String(cString: strerror(errno))
}

/// What all the folders one virtual machine was ever shown may weigh, a folder being its path and about 135 bytes more.
/// macOS keeps something of each until the machine ends, also when it is shown no more, and at 512 KiB the machine's
/// process dies and every container with it: after 2,960 folders with paths of 45 bytes, 1,420 of 234 (measured on macOS
/// 27). The same path again weighs nothing. This stops at about 2,200 folders of ordinary names.
let heaviestFolders = 460 << 10

/// The links, in a folder of their own in the run directory.
struct BindFolders {
    let folder: String
    private var empty: String { folder + "/.gone" }

    /// Begins with none: what an earlier virtual machine was shown is over. Nil if the folder cannot be made.
    init?(run: String) {
        folder = run + "/binds"
        if let listed = opendir(folder) {
            while let entry = readdir(listed) {
                withUnsafePointer(to: &entry.pointee.d_name.0) { _ = unlinkat(dirfd(listed), $0, 0) }
            }
            closedir(listed)
        }
        for (path, mode) in [(folder, mode_t(0o700)), (empty, 0o500)] {
            if mkdir(path, mode) != 0 && errno != EEXIST { return nil }
        }
    }

    func link(_ name: String) -> String { folder + "/" + name }

    /// Refuses a set that would bring the folders ever shown over `heaviestFolders`; `ever` is what was, by path.
    func weigh(_ dirs: [String: String], ever: Set<String>) throws {
        if ever.union(dirs.values).reduce(0, { $0 + 140 + $1.utf8.count }) <= heaviestFolders { return }
        throw Refused(why: "it was given \(ever.count) different folders since it started, and macOS allows no more. Stop the engine and start it again")
    }

    /// Turns the link of each folder to where it is. One that is `shown` already and is gone (the daemon says so, or it is
    /// seen here) keeps its place by the empty folder; a new one that cannot be shown refuses the request, by its path.
    func turn(_ dirs: [String: String], shown: [String: String], gone: Set<String>) throws {
        for (name, path) in dirs {
            if name.isEmpty || name.hasPrefix(".") || name.contains("/") { throw Refused(why: "\(name) is no name for a folder") }
            guard let why = gone.contains(name) ? "it is gone" : unshowable(path) else {
                try point(name, path)
                continue
            }
            if shown[name] != path { throw Refused(why: "\(path): \(why)") }
            try point(name, empty)
        }
    }

    /// Never without a link in between: macOS may be looking at it.
    private func point(_ name: String, _ path: String) throws {
        let next = folder + "/.next-" + name
        unlink(next)
        guard symlink(path, next) == 0, rename(next, link(name)) == 0 else {
            throw Refused(why: "\(link(name)): \(String(cString: strerror(errno)))")
        }
    }

    /// The links of folders that are no longer shown.
    func forget(_ names: [String]) { for name in names { unlink(link(name)) } }
}

/// The longest request the admin socket takes: some thousands of shared folders.
let longestRequest = 1 << 20

/// One request line from `read`; nil if it is over `most`. It is read to its end all the same: a client that is still
/// writing would not hear the answer.
func requestLine(most: Int = longestRequest, _ read: (UnsafeMutableRawPointer, Int) -> Int) -> Data? {
    var line = Data()
    var over = false
    var buffer = [UInt8](repeating: 0, count: 16384)
    while true {
        let n = read(&buffer, buffer.count)
        if n <= 0 { break }
        let part = buffer.prefix(n)
        let end = part.firstIndex(of: 10)
        if line.count + (end ?? n) > most { over = true } else if !over { line.append(contentsOf: part[..<(end ?? n)]) }
        if end != nil { break }
    }
    return over ? nil : line
}
