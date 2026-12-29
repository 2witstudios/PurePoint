// PurePoint's windows on the screen, front first, by their size: `main` is the large one, `question` Sparkle's.
import AppKit
let pids = Set(NSRunningApplication.runningApplications(withBundleIdentifier: "com.2witstudios.PurePoint").map { Int($0.processIdentifier) })
let all = CGWindowListCopyWindowInfo([.optionOnScreenOnly, .excludeDesktopElements], kCGNullWindowID) as? [[String: Any]] ?? []
var said: [String] = []
for one in all where pids.contains(one[kCGWindowOwnerPID as String] as? Int ?? -1) {
    guard one[kCGWindowLayer as String] as? Int == 0, let raw = one[kCGWindowBounds as String] as? NSDictionary,
        let f = CGRect(dictionaryRepresentation: raw), f.width > 100, f.height > 100 else { continue }
    said.append(f.width > 600 ? "main" : "question")
    FileHandle.standardError.write(Data("\(said.last!) \(f)\n".utf8))
}
print(said.joined(separator: ">"))
