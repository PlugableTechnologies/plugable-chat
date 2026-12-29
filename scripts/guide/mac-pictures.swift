// Take the guide pictures from the real app on a Mac: one launch per entry of pictures.json, driven by visible names.
//   swift scripts/guide/mac-pictures.swift <plugable-chat binary> <out dir> [session,session] [--dump]
// Each picture gets a .json beside it with the position of every marked control, so callouts are drawn from what was
// really on screen. Only the process started here is driven.
import AppKit
import ApplicationServices
import Foundation

var onFail: () -> Void = {}
func fail(_ m: String) -> Never { onFail(); FileHandle.standardError.write(Data(("FAILED: " + m + "\n").utf8)); cleanUp(); exit(1) }
var running: Process?
func cleanUp() {
    guard let p = running, p.isRunning else { return }
    p.terminate()
    for _ in 0..<40 where p.isRunning { usleep(250_000) }
    if p.isRunning { kill(p.processIdentifier, SIGKILL) }
}

// A run cut off by `timeout` must not leave its app open.
for sig in [SIGTERM, SIGINT] { signal(sig) { _ in fail("stopped before it finished") } }
guard AXIsProcessTrusted(), CGPreflightScreenCaptureAccess() else { fail("needs Accessibility and Screen Recording permission") }
let argv = CommandLine.arguments
guard argv.count >= 3 else { fail("usage: mac-pictures.swift <binary> <out> [sessions] [--dump]") }
let binary = argv[1], out = URL(fileURLWithPath: argv[2])
let only = argv.count > 3 && !argv[3].hasPrefix("--") ? Set(argv[3].split(separator: ",").map(String.init)) : []
let dump = argv.contains("--dump")
let here = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
let root = here.deletingLastPathComponent().deletingLastPathComponent()
let list = try! JSONSerialization.jsonObject(with: Data(contentsOf: here.appendingPathComponent("pictures.json"))) as! [String: Any]
try! FileManager.default.createDirectory(at: out, withIntermediateDirectories: true)

func attr(_ n: AXUIElement, _ k: String) -> CFTypeRef? { var v: CFTypeRef?; return AXUIElementCopyAttributeValue(n, k as CFString, &v) == .success ? v : nil }
func names(_ n: AXUIElement) -> [String] {
    [kAXTitleAttribute, kAXDescriptionAttribute, kAXValueAttribute, "AXPlaceholderValue"].compactMap { attr(n, $0) as? String }
        .map { $0.trimmingCharacters(in: .whitespacesAndNewlines) }.filter { !$0.isEmpty }
}
func role(_ n: AXUIElement) -> String { attr(n, kAXRoleAttribute) as? String ?? "" }
func rect(_ n: AXUIElement) -> CGRect? {
    guard let p = attr(n, kAXPositionAttribute), let s = attr(n, kAXSizeAttribute) else { return nil }
    var o = CGPoint.zero, z = CGSize.zero
    AXValueGetValue(p as! AXValue, .cgPoint, &o); AXValueGetValue(s as! AXValue, .cgSize, &z)
    return CGRect(origin: o, size: z)
}
func walk(_ n: AXUIElement, _ depth: Int = 0, _ visit: (AXUIElement, Int) -> Bool) -> Bool {
    if depth > 60 || role(n) == kAXMenuBarRole || role(n) == kAXSheetRole { return false }  // the Apple menu and the file panel list the user's own files
    if visit(n, depth) { return true }
    for c in attr(n, kAXChildrenAttribute) as? [AXUIElement] ?? [] where walk(c, depth + 1, visit) { return true }
    return false
}
let clickable: Set<String> = [kAXButtonRole, "AXLink", kAXCheckBoxRole, kAXRadioButtonRole, kAXPopUpButtonRole, "AXMenuItem", "AXTab", kAXTextFieldRole, kAXTextAreaRole, "AXDisclosureTriangle", "AXSearchField"]
/// "Name" is an exact match, "Name*" a prefix, "*part*" anything containing it; "Name#2" is the second match.
func find(_ app: AXUIElement, _ want: String, controls: Bool) -> AXUIElement? {
    var w = want, nth = 1
    if let h = w.lastIndex(of: "#"), let k = Int(w[w.index(after: h)...]) { nth = k; w = String(w[..<h]) }
    // The page shows some labels in capitals (CSS), and the accessibility tree repeats what is shown.
    w = w.lowercased()
    let test: (String) -> Bool = w.hasPrefix("*") ? { $0.contains(w.trimmingCharacters(in: ["*"])) } : w.hasSuffix("*") ? { $0.hasPrefix(String(w.dropLast())) } : { $0 == w }
    var hit: AXUIElement?
    _ = walk(app) { n, _ in
        if controls && !clickable.contains(role(n)) { return false }
        guard names(n).map({ $0.lowercased() }).contains(where: test) else { return false }
        nth -= 1; if nth == 0 { hit = n; return true }; return false
    }
    return hit
}
func wait(_ app: AXUIElement, _ want: String, controls: Bool, _ seconds: Double) -> AXUIElement? {
    let end = Date().addingTimeInterval(seconds)
    repeat { if let n = find(app, want, controls: controls) { return n }; usleep(300_000)
        if !(running?.isRunning ?? false) { fail("the app exited while waiting for \(want)") } } while Date() < end
    return nil
}
func windowID(_ pid: pid_t) -> (CGWindowID, CGRect)? {
    let all = CGWindowListCopyWindowInfo([.optionOnScreenOnly, .excludeDesktopElements], kCGNullWindowID) as? [[String: Any]] ?? []
    return all.filter { $0[kCGWindowOwnerPID as String] as? pid_t == pid && $0[kCGWindowLayer as String] as? Int == 0 }.compactMap { w in
        guard let b = CGRect(dictionaryRepresentation: w[kCGWindowBounds as String] as! CFDictionary) else { return nil }
        return (w[kCGWindowNumber as String] as! CGWindowID, b)
    }.max { $0.1.width * $0.1.height < $1.1.width * $1.1.height }
}

func press(_ pid: pid_t, _ code: CGKeyCode, _ flags: CGEventFlags = [], _ text: String? = nil) {
    guard frontPid() == pid else { fail("the app is not in front, so no keys were sent") }
    for down in [true, false] {
        let e = CGEvent(keyboardEventSource: nil, virtualKey: code, keyDown: down)!; e.flags = flags
        if let text { var u = Array(text.utf16); e.keyboardSetUnicodeString(stringLength: u.count, unicodeString: &u) }
        e.post(tap: .cghidEventTap); usleep(8_000)
    }
}
/// The system's own record of the front app. NSWorkspace needs a run loop to notice a change, and the accessibility
/// "focused application" can name the file picker's separate process instead of the app that opened it.
func frontPid() -> pid_t {
    func ask(_ args: [String]) -> String {
        let c = Process(), o = Pipe(); c.executableURL = URL(fileURLWithPath: "/usr/bin/lsappinfo"); c.arguments = args; c.standardOutput = o
        guard (try? c.run()) != nil else { return "" }
        let d = o.fileHandleForReading.readDataToEndOfFile(); c.waitUntilExit(); return String(decoding: d, as: UTF8.self)
    }
    let front = ask(["front"]).trimmingCharacters(in: .whitespacesAndNewlines)
    return pid_t(ask(["info", "-only", "pid", front]).filter(\.isNumber)) ?? -1
}
func bringForward(_ app: AXUIElement, _ pid: pid_t) {
    for _ in 0..<6 where frontPid() != pid {
        AXUIElementSetAttributeValue(app, kAXFrontmostAttribute as CFString, kCFBooleanTrue)
        if let w = (attr(app, kAXWindowsAttribute) as? [AXUIElement])?.first { AXUIElementPerformAction(w, kAXRaiseAction as CFString) }
        NSRunningApplication(processIdentifier: pid)?.activate(options: [.activateAllWindows])
        sleep(1)
    }
}
func expand(_ s: String, _ home: String) -> String { s.replacingOccurrences(of: "{files}", with: root.appendingPathComponent("test-data/tester-files").path).replacingOccurrences(of: "{home}", with: home) }

for s in list["sessions"] as! [[String: Any]] {
    let name = s["name"] as! String
    if !only.isEmpty && !only.contains(name) { continue }
    if let on = s["on"] as? [String], !on.contains("mac") { continue }
    let home = FileManager.default.temporaryDirectory.appendingPathComponent("guide-\(name)-\(UUID().uuidString.prefix(6))").path
    let p = Process(); p.executableURL = URL(fileURLWithPath: binary)
    p.arguments = ["--chat-home", home, "--theme", "light"] + (s["args"] as? [String] ?? []).map { expand($0, home) }
    let said = out.appendingPathComponent("app-\(name).txt").path  // what the app printed, for when a session fails
    FileManager.default.createFile(atPath: said, contents: nil)
    p.standardOutput = FileHandle(forWritingAtPath: said); p.standardError = p.standardOutput
    try! p.run(); running = p
    let app = AXUIElementCreateApplication(p.processIdentifier)
    // A picture of where it stopped, as on Windows.
    let shootFailure = { if let (wid, _) = windowID(p.processIdentifier) { let c = Process(); c.executableURL = URL(fileURLWithPath: "/usr/sbin/screencapture")
        c.arguments = ["-x", "-o", "-l\(wid)", out.appendingPathComponent("failed-\(name).png").path]; try? c.run(); c.waitUntilExit() } }
    onFail = shootFailure
    if dump { onFail = { shootFailure(); _ = walk(app) { n, d in let t = names(n), r = role(n)
        if ["AXWindow", "AXSheet", kAXTextFieldRole, kAXButtonRole, "AXHeading"].contains(r) { print(String(repeating: " ", count: d) + r + " " + t.map { String($0.prefix(60)) }.joined(separator: " | ")) }; return false } } }
    guard wait(app, "New Chat", controls: true, 60) != nil else { fail("\(name): the window never appeared") }
    if let w = (attr(app, kAXWindowsAttribute) as? [AXUIElement])?.first {
        var o = CGPoint(x: 60, y: 60), z = CGSize(width: 1180, height: 760)
        AXUIElementSetAttributeValue(w, kAXSizeAttribute as CFString, AXValueCreate(.cgSize, &z)!)
        AXUIElementSetAttributeValue(w, kAXPositionAttribute as CFString, AXValueCreate(.cgPoint, &o)!)
    }
    for step in s["steps"] as! [[String: Any]] {
        let limit = step["timeout"] as? Double ?? 40
        if let on = step["on"] as? String, on != "mac" { continue }
        if let t = step["click"] as? String {
            guard let n = wait(app, t, controls: true, limit) else { fail("\(name): no control named \(t)") }
            AXUIElementPerformAction(n, "AXScrollToVisible" as CFString)
            guard AXUIElementPerformAction(n, kAXPressAction as CFString) == .success else { fail("\(name): cannot press \(t)") }
            usleep(600_000)
        } else if let t = step["type"] as? [String] {
            guard let n = wait(app, t[0], controls: true, limit) else { fail("\(name): no field named \(t[0])") }
            AXUIElementSetAttributeValue(n, kAXFocusedAttribute as CFString, kCFBooleanTrue)
            guard AXUIElementSetAttributeValue(n, kAXValueAttribute as CFString, expand(t[1], home) as CFString) == .success else { fail("\(name): cannot type in \(t[0])") }
            usleep(400_000)
        } else if let t = step["wait"] as? String {
            guard wait(app, t, controls: false, limit) != nil else { fail("\(name): never saw \(t)") }
        } else if let t = step["gone"] as? String {
            let end = Date().addingTimeInterval(limit)
            while find(app, t, controls: false) != nil { if Date() > end { fail("\(name): still showing \(t)") }; usleep(300_000) }
        } else if let t = step["show"] as? String {
            guard let n = wait(app, t, controls: false, limit) else { fail("\(name): nothing named \(t) to show") }
            AXUIElementPerformAction(n, "AXScrollToVisible" as CFString); usleep(500_000)
        } else if let t = step["choose"] as? String {
            // The system file picker: Go to Folder, the path, then Open. Keys go to this process only.
            // The file panel runs in another process and ignores keys posted to the app, so these are real keystrokes.
            // Each one is sent only while this app is confirmed to be in front, so nothing reaches another program.
            bringForward(app, p.processIdentifier)
            press(p.processIdentifier, 5, [.maskCommand, .maskShift]); sleep(1)
            for ch in expand(t, home) { press(p.processIdentifier, 0, [], String(ch)) }
            sleep(1); press(p.processIdentifier, 36); sleep(1); press(p.processIdentifier, 36); sleep(1)
        } else if let t = step["pause"] as? Double { usleep(UInt32(t * 1_000_000))
        } else if let id = step["shot"] as? String {
            usleep(500_000)
            guard let (wid, frame) = windowID(p.processIdentifier) else { fail("\(name): no window to photograph") }
            var marks: [[String: Any]] = []
            for m in step["mark"] as? [String] ?? [] {
                guard let n = find(app, m, controls: true) ?? find(app, m, controls: false), let r = rect(n) else { fail("\(id): cannot mark \(m)") }
                guard frame.intersects(r) else { fail("\(id): \(m) is not on screen") }
                marks.append(["name": m, "x": (r.minX - frame.minX) / frame.width, "y": (r.minY - frame.minY) / frame.height, "w": r.width / frame.width, "h": r.height / frame.height])
            }
            let png = out.appendingPathComponent("\(id).png")
            let c = Process(); c.executableURL = URL(fileURLWithPath: "/usr/sbin/screencapture"); c.arguments = ["-x", "-o", "-l\(wid)", png.path]
            try! c.run(); c.waitUntilExit()
            guard c.terminationStatus == 0, FileManager.default.fileExists(atPath: png.path) else { fail("\(id): screenshot failed") }
            let info: [String: Any] = ["id": id, "platform": "mac", "marks": marks]
            try! JSONSerialization.data(withJSONObject: info, options: [.prettyPrinted, .sortedKeys]).write(to: out.appendingPathComponent("\(id).json"))
            print("took \(id)")
        }
    }
    if dump { _ = walk(app) { n, d in let t = names(n); if !t.isEmpty { print(String(repeating: " ", count: d) + role(n) + " " + t.map { String($0.prefix(90)) }.joined(separator: " | ")) }; return false } }
    cleanUp()
}
