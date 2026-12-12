import AppKit
import Foundation
import Darwin

let contents = Bundle.main.bundleURL.appendingPathComponent("Contents")
let resources = contents.appendingPathComponent("Resources")
let python = resources.appendingPathComponent("runtime/bin/python")
let root = Bundle.main.bundleURL.deletingLastPathComponent()
let state = root.appendingPathComponent("state")
let folder = FileManager.default.homeDirectoryForCurrentUser.appendingPathComponent("RDC-Workspace")
let executable = contents.appendingPathComponent("MacOS/RDC")
let args = Array(CommandLine.arguments.dropFirst())

// The GUI and assistant run exactly the same bundled runtime.
func runBundled(_ args: [String]) -> Never {
    var values: [UnsafeMutablePointer<CChar>?] = ([python.path, "-IB"] + args).map { strdup($0) }
    values.append(nil)
    _ = values.withUnsafeMutableBufferPointer { execv(python.path, $0.baseAddress!) }
    exit(70)
}
if args == ["--stdio"] {
    runBundled(["-m", "rdc", "stdio", "--state-dir", state.path])
}
if args == ["--check"] {
    runBundled([resources.appendingPathComponent("check.py").path])
}
if !args.isEmpty { exit(64) }

final class Desktop: NSObject, NSApplicationDelegate {
    var window: NSWindow!
    let status = NSTextField(labelWithString: "Checking your Mac…")
    let details = NSTextField(wrappingLabelWithString: "Checking the local workspace and Core Connect.")
    let refresh = NSButton(title:"Check again",target:nil,action:nil)
    let copyButton = NSButton(title:"Copy assistant settings",target:nil,action:nil)
    let openButton = NSButton(title:"Open workspace",target:nil,action:nil)
    var checking = false
    func applicationDidFinishLaunching(_ n: Notification) {
        window = NSWindow(contentRect:NSRect(x:0,y:0,width:598,height:384),
                          styleMask:[.titled,.closable,.miniaturizable],backing:.buffered,defer:false)
        window.title = "RDC"
        window.isReleasedWhenClosed = false
        let view = window.contentView!
        func label(_ s:String,_ y:CGFloat,_ size:CGFloat,_ weight:NSFont.Weight = .regular,
                   _ color:NSColor = .labelColor,_ height:CGFloat = 26) {
            let l = NSTextField(wrappingLabelWithString:s)
            l.font = .systemFont(ofSize:size,weight:weight)
            l.textColor = color
            l.frame = NSRect(x:28,y:y,width:542,height:height)
            view.addSubview(l)
        }
        label("TOC EQUIP    /    TOC Ministries",331,13,.medium,.secondaryLabelColor)
        label("Remote Desktop Commander",286,27,.bold,.labelColor,36)
        let icon = NSImageView(frame:NSRect(x:495,y:286,width:70,height:70))
        icon.image = NSApp.applicationIconImage
        view.addSubview(icon)
        let line = NSBox(frame:NSRect(x:28,y:272,width:542,height:1))
        line.boxType = .separator
        view.addSubview(line)
        status.font = .systemFont(ofSize:19,weight:.semibold)
        status.frame = NSRect(x:28,y:221,width:390,height:28)
        view.addSubview(status)
        details.font = .systemFont(ofSize:14)
        details.frame = NSRect(x:28,y:166,width:540,height:50)
        view.addSubview(details)
        func button(_ b:NSButton,_ frame:NSRect,_ action:Selector) {
            b.frame = frame
            b.bezelStyle = .rounded
            b.target = self
            b.action = action
            view.addSubview(b)
        }
        button(refresh,NSRect(x:427,y:219,width:146,height:34),#selector(check))
        button(openButton,NSRect(x:19,y:127,width:163,height:36),#selector(showFolder))
        button(copyButton,NSRect(x:185,y:127,width:209,height:36),#selector(copySettings))
        openButton.bezelColor = .controlAccentColor
        label("ChatGPT connection",76,14,.semibold)
        label("Ask ChatGPT to check its existing RDC connection. This window checks the local app only. Your computer stays in control of file and command permissions.",17,13,.regular,.secondaryLabelColor,59)
        window.center()
        window.makeKeyAndOrderFront(nil)
        NSApp.activate(ignoringOtherApps:true)
        check()
    }
    @objc func check() {
        if checking { return }
        checking = true
        copyButton.title = "Copy assistant settings"
        copyButton.isEnabled = false
        openButton.isEnabled = false
        refresh.isEnabled = false
        status.stringValue = "Checking your Mac…"
        status.textColor = .secondaryLabelColor
        let p = Process()
        p.executableURL = executable
        p.arguments = ["--check"]
        p.standardOutput = FileHandle.nullDevice
        p.standardError = FileHandle.nullDevice
        p.terminationHandler = { [weak self] proc in
            DispatchQueue.main.async { self?.finished(proc.terminationStatus == 0) }
        }
        do { try p.run() } catch { finished(false) }
    }
    func finished(_ ok:Bool) {
        checking = false
        refresh.isEnabled = true
        copyButton.isEnabled = ok
        openButton.isEnabled = ok
        status.textColor = ok ? .systemGreen : .systemOrange
        status.stringValue = ok ? "RDC is ready on this Mac" : "Local check incomplete"
        details.stringValue = ok
            ? "Alpha 16 includes Core Connect. Your RDC-Workspace folder is available. Copy the settings to connect a local AI assistant."
            : "Check your RDC-Workspace folder and keep the app in RDC-Alpha16. Run the local check again."
    }
    @objc func showFolder() {
        if (try? folder.resourceValues(forKeys:[.isSymbolicLinkKey]).isSymbolicLink) == false {
            NSWorkspace.shared.open(folder)
        }
    }
    @objc func copySettings() {
        let config = ["mcpServers":["rdc":["command":executable.path,"args":["--stdio"]] as [String:Any]]]
        guard let data = try? JSONSerialization.data(withJSONObject:config,options:[.prettyPrinted,.sortedKeys]),
              let text = String(data:data,encoding:.utf8) else { return }
        let pb = NSPasteboard.general
        pb.clearContents()
        if pb.setString(text,forType:.string) { copyButton.title = "Settings copied" }
    }
    func applicationShouldTerminateAfterLastWindowClosed(_ sender:NSApplication) -> Bool { true }
}
let app = NSApplication.shared
let delegate = Desktop()
app.delegate = delegate
app.setActivationPolicy(.regular)
app.run()
