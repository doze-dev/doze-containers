// fswatch DIRECTORY...
//
// Watches directory trees of the Mac and prints one line for each path that changed, as soon as the kernel
// says so: "event", a tab, the path. It prints "!watching" once every watch is set and ends when its standard
// input closes.
//
// This is the host half of file events for bind mounts (`vmtest binds-watch`): the guest's kernel is not told
// when a shared file changes on the Mac, so whoever plays the engine reads these lines and passes the paths
// to the agent (`file-events`), which raises the event in the guest.
//
// It uses kqueue (through Dispatch's file system sources): one open descriptor for every directory and every
// file under the trees, which is right for a test's tree and wrong for `node_modules`. The real engine should
// hold one FSEvents stream for each bound directory instead (kFSEventStreamCreateFlagFileEvents with
// kFSEventStreamCreateFlagNoDefer): the same lines, no descriptor for each file. An FSEvents form of this
// helper was written first and received no events at all where these tests are run (a sandboxed session),
// so it could not be tested and is not here.
import Foundation

setvbuf(stdout, nil, _IOLBF, 0)
let roots = Array(CommandLine.arguments.dropFirst())
guard !roots.isEmpty else {
    FileHandle.standardError.write("usage: fswatch DIRECTORY...\n".data(using: .utf8)!)
    exit(64)
}
let queue = DispatchQueue(label: "fswatch")
var sources: [String: DispatchSourceFileSystemObject] = [:]
/// What each watched directory held when it was last read: name to inode.
var listings: [String: [String: UInt64]] = [:]

func inode(_ path: String) -> UInt64? {
    var info = stat()
    return lstat(path, &info) == 0 ? UInt64(info.st_ino) : nil
}

func isDirectory(_ path: String) -> Bool {
    var info = stat()
    return lstat(path, &info) == 0 && (info.st_mode & S_IFMT) == S_IFDIR
}

func entries(_ directory: String) -> [String: UInt64] {
    var found: [String: UInt64] = [:]
    for name in (try? FileManager.default.contentsOfDirectory(atPath: directory)) ?? [] {
        if let number = inode(directory + "/" + name) { found[name] = number }
    }
    return found
}

/// Reads a directory again and reports every name that came, went, or now names another file.
func rescan(_ directory: String) {
    let before = listings[directory] ?? [:]
    let now = entries(directory)
    listings[directory] = now
    for (name, number) in now where before[name] != number {
        let path = directory + "/" + name
        print("event\t" + path)
        forget(path)
        watch(path, announce: true)
    }
    for name in before.keys where now[name] == nil {
        print("event\t" + directory + "/" + name)
        forget(directory + "/" + name)
    }
}

func forget(_ path: String) {
    sources.removeValue(forKey: path)?.cancel()
    listings.removeValue(forKey: path)
}

func watch(_ path: String, announce: Bool) {
    let descriptor = open(path, O_EVTONLY | O_SYMLINK)
    guard descriptor >= 0 else { return }
    let events: DispatchSource.FileSystemEvent = [.write, .extend, .delete, .rename, .attrib]
    let source = DispatchSource.makeFileSystemObjectSource(fileDescriptor: descriptor, eventMask: events, queue: queue)
    let directory = isDirectory(path)
    source.setEventHandler {
        // A source that was replaced (the name now names another file) says nothing more.
        guard sources[path] === source else { return }
        if directory && !source.data.isDisjoint(with: [.write, .extend]) {
            rescan(path)
        } else {
            print("event\t" + path)
        }
    }
    source.setCancelHandler { close(descriptor) }
    sources[path] = source
    source.resume()
    if directory {
        listings[path] = entries(path)
        for name in listings[path]!.keys {
            if announce { print("event\t" + path + "/" + name) }
            watch(path + "/" + name, announce: announce)
        }
    }
}

queue.sync {
    for root in roots { watch(root, announce: false) }
}
print("!watching")
Thread.detachNewThread {
    var byte: UInt8 = 0
    while read(0, &byte, 1) > 0 {}
    exit(0)
}
dispatchMain()
