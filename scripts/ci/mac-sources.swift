// Run against the PID of an isolated test instance only. Never send global keystrokes.
import ApplicationServices
import Foundation

func fail(_ message: String) -> Never {
    FileHandle.standardError.write(Data((message + "\n").utf8))
    exit(1)
}

guard AXIsProcessTrusted() else { fail("Accessibility unavailable for this runner. No test performed.") }
guard CommandLine.arguments.count == 2, let pid = Int32(CommandLine.arguments[1]), pid > 0 else {
    fail("Expected a Plugable Chat test PID")
}
let app = AXUIElementCreateApplication(pid)
func attribute(_ node: AXUIElement, _ key: String) -> CFTypeRef? {
    var value: CFTypeRef?
    guard AXUIElementCopyAttributeValue(node, key as CFString, &value) == .success else { return nil }
    return value
}
func button(_ label: String) -> AXUIElement {
    let deadline = Date().addingTimeInterval(40)
    repeat {
        var nodes = [app]
        var remaining = 3000
        while let node = nodes.popLast(), remaining > 0 {
            remaining -= 1
            if attribute(node, kAXRoleAttribute) as? String == kAXButtonRole,
               [kAXTitleAttribute, kAXDescriptionAttribute, kAXValueAttribute].contains(where: {
                   attribute(node, $0) as? String == label
               }) { return node }
            nodes += attribute(node, kAXChildrenAttribute) as? [AXUIElement] ?? []
        }
        Thread.sleep(forTimeInterval: 0.25)
    } while Date() < deadline
    fail("Missing accessible button: " + label)
}
guard AXUIElementPerformAction(button("Sources"), kAXPressAction as CFString) == .success else {
    fail("Cannot activate Sources")
}
_ = button("Import JSON")
_ = button("Open SQLite file")
print("Sources navigation passed")
