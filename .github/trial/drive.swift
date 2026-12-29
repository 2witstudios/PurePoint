// Works an app by its accessibility tree: drive <bundle ID> <command> …
//   tree | wait <what> [s] | gone <what> [s] | press <what> [s] | enabled <what> | show <what> | wheel <what> <lines>
// <what>: [AXRole:]id=…  =exact words  or words it contains
import AppKit
import ApplicationServices

let args = Array(CommandLine.arguments.dropFirst())
func fail(_ why: String) -> Never { FileHandle.standardError.write(Data((why + "\n").utf8)); exit(1) }
guard AXIsProcessTrusted() else { fail("not allowed to use Accessibility") }
guard args.count >= 2, let app = NSRunningApplication.runningApplications(withBundleIdentifier: args[0]).first
else { fail("the app isn't running") }
let root = AXUIElementCreateApplication(app.processIdentifier)
AXUIElementSetMessagingTimeout(root, 10)

func get(_ e: AXUIElement, _ name: String) -> CFTypeRef? {
    var out: CFTypeRef?
    return AXUIElementCopyAttributeValue(e, name as CFString, &out) == .success ? out : nil
}
func text(_ e: AXUIElement, _ name: String) -> String? { get(e, name).flatMap { ($0 as? String) ?? ($0 as? NSNumber)?.stringValue } }
func words(_ e: AXUIElement) -> [String] {
    ["AXTitle", "AXDescription", "AXValue"].compactMap { text(e, $0) }.filter { !$0.isEmpty }
}
func children(_ e: AXUIElement) -> [AXUIElement] { get(e, "AXChildren") as? [AXUIElement] ?? [] }

/// Depth first; `see` returns true to stop.
@discardableResult
func walk(_ e: AXUIElement, _ depth: Int = 0, _ see: (AXUIElement, Int) -> Bool) -> Bool {
    if see(e, depth) { return true }
    guard depth < 80 else { return false }
    return children(e).contains { walk($0, depth + 1, see) }
}

func find(_ what: String) -> AXUIElement? {
    var role: String?, rest = what
    if what.hasPrefix("AX"), let colon = what.firstIndex(of: ":") {
        role = String(what[..<colon]); rest = String(what[what.index(after: colon)...])
    }
    var found: AXUIElement?
    walk(root) { e, _ in
        if let role, text(e, "AXRole") != role { return false }
        let hit = rest.hasPrefix("id=") ? text(e, "AXIdentifier") == String(rest.dropFirst(3))
            : rest.hasPrefix("=") ? words(e).contains(String(rest.dropFirst()))
            : words(e).contains { $0.contains(rest) }
        if hit { found = e }
        return hit
    }
    return found
}
func until(_ seconds: Double, _ done: () -> Bool) -> Bool {
    let end = Date().addingTimeInterval(seconds)
    repeat { if done() { return true }; usleep(200_000) } while Date() < end
    return false
}
func enabled(_ e: AXUIElement) -> Bool { (get(e, "AXEnabled") as? Bool) ?? true }
func frame(_ e: AXUIElement) -> CGRect {
    var p = CGPoint.zero, s = CGSize.zero
    if let v = get(e, "AXPosition") { AXValueGetValue(v as! AXValue, .cgPoint, &p) }
    if let v = get(e, "AXSize") { AXValueGetValue(v as! AXValue, .cgSize, &s) }
    return CGRect(origin: p, size: s)
}
func post(_ type: CGEventType, at p: CGPoint) {
    CGEvent(mouseEventSource: nil, mouseType: type, mouseCursorPosition: p, mouseButton: .left)?.post(tap: .cghidEventTap)
    usleep(60_000)
}
let what = args.count > 2 ? args[2] : ""
let time = args.count > 3 ? Double(args[3]) ?? 15 : 15

switch args[1] {
case "tree":
    walk(root) { e, depth in
        // The menus are long and always the same.
        if text(e, "AXRole") == "AXMenuBar" { return false }
        if text(e, "AXRole") == "AXMenuBarItem" || text(e, "AXRole") == "AXMenu" || text(e, "AXRole") == "AXMenuItem" { return false }
        print(String(repeating: " ", count: depth), text(e, "AXRole") ?? "?", text(e, "AXIdentifier").map { "id=\($0)" } ?? "",
            words(e).map { "“\($0.prefix(160))”" }.joined(separator: " "), enabled(e) ? "" : "(disabled)")
        return false
    }
case "wait": if !until(time, { find(what) != nil }) { fail("not there: \(what)") }
case "gone": if !until(time, { find(what) == nil }) { fail("still there: \(what)") }
case "enabled":
    guard let e = find(what) else { fail("not there: \(what)") }
    print(enabled(e))
case "show":
    guard let e = find(what) else { fail("not there: \(what)") }
    print((words(e) + [(get(e, "AXSelected") as? Bool) == true ? "[selected]" : ""]).joined(separator: " | "))
case "press", "click":
    var target: AXUIElement?
    guard until(time, { target = find(what); return target.map(enabled) ?? false }), let e = target else { fail("can't be pressed: \(what)") }
    var names: CFArray?
    AXUIElementCopyActionNames(e, &names)
    if args[1] == "press", (names as? [String] ?? []).contains("AXPress") {
        let said = AXUIElementPerformAction(e, "AXPress" as CFString)
        // A press that opens a menu or sheet can answer late.
        if said != .success && said != .cannotComplete { fail("pressing failed: \(said.rawValue)") }
    } else {
        app.activate(); usleep(200_000)
        let f = frame(e), p = CGPoint(x: f.midX, y: f.midY)
        post(.mouseMoved, at: p); post(.leftMouseDown, at: p); post(.leftMouseUp, at: p)
    }
case "wheel":
    guard let e = find(what) else { fail("not there: \(what)") }
    app.activate(); usleep(200_000)
    let f = frame(e)
    post(.mouseMoved, at: CGPoint(x: f.midX, y: f.midY))
    let lines = Int32(args.count > 3 ? args[3] : "-10") ?? -10
    for _ in 0..<abs(lines) {
        CGEvent(scrollWheelEvent2Source: nil, units: .line, wheelCount: 1, wheel1: lines < 0 ? -1 : 1, wheel2: 0, wheel3: 0)?
            .post(tap: .cghidEventTap)
        usleep(20_000)
    }
default: fail("no such command")
}
