// TOC Ministries: an observation-only native panel. No capture, input or network APIs.
import AppKit
import Foundation
import ImageIO
import Darwin

// Foundation can rewrite a canonical /private/var path to /var on macOS.
func isCanonicalDirectory(_ directory:URL) -> Bool {
    guard let resolved = realpath(directory.path, nil) else { return false }
    defer { free(resolved) }
    return directory.path == String(cString:resolved)
}

// The worker owns one end of an anonymous socketpair. Read complete packets
// off the AppKit thread and keep at most one pending frame when drawing lags.
final class FrameInbox<Packet>: @unchecked Sendable {
    let fd: Int32
    private let lock = NSLock()
    private var latest: Packet?
    private let decode: @Sendable (Data) -> Packet
    private var ended = false
    private var started = false
    private var notificationPending = false
    private var onReady: (@Sendable () -> Void)?

    init(fd: Int32, decode: @escaping @Sendable (Data) -> Packet) { self.fd = fd; self.decode = decode }

    private func readExactly(_ length: Int) -> Data? {
        var data = Data(count: length)
        let complete = data.withUnsafeMutableBytes { (bytes: UnsafeMutableRawBufferPointer) -> Bool in
            guard let start = bytes.baseAddress else { return false }
            var offset = 0
            while offset < length {
                let count = recv(fd, start.advanced(by: offset), length - offset, 0)
                if count < 0 && errno == EINTR { continue }
                if count <= 0 { return false }
                offset += count
            }
            return true
        }
        return complete ? data : nil
    }

    // A single edge-triggered notification covers all pending decoded frames.
    // The callback is never invoked while holding the inbox lock. The timer
    // remains an independent watchdog and may consume a frame first.
    private func publish(_ packet: Packet?, ended: Bool = false) {
        let notify = lock.withLock {
            self.ended = ended
            latest = ended ? nil : packet
            guard onReady != nil, !notificationPending else { return false }
            notificationPending = true
            return true
        }
        guard notify else { return }
        CFRunLoopPerformBlock(CFRunLoopGetMain(),
                             [RunLoop.Mode.default.rawValue as CFString, RunLoop.Mode.common.rawValue as CFString, RunLoop.Mode.eventTracking.rawValue as CFString] as CFArray) { [weak self] in
            guard let self = self else { return }
            let callback = self.lock.withLock {
                self.notificationPending = false
                return self.onReady
            }
            callback?()
        }
        CFRunLoopWakeUp(CFRunLoopGetMain())
    }

    func start(onReady: (@Sendable () -> Void)? = nil) {
        let launch = lock.withLock {
            guard !started else { return false }
            started = true
            self.onReady = onReady
            return true
        }
        guard launch else { return }
        DispatchQueue.global(qos: .userInitiated).async {
            while let header = self.readExactly(4) {
                let size = header.reduce(0) { ($0 << 8) | Int($1) }
                guard size > 0, size <= 12 * 1024 * 1024, let raw = self.readExactly(size) else { break }
                // Do not hold the inbox lock while decoding. The UI must
                // remain able to expire the previous image during a slow decode.
                let packet = autoreleasepool { self.decode(raw) }
                self.publish(packet)
            }
            self.publish(nil, ended: true)
        }
    }

    func take() -> (value: Packet?, ended: Bool) {
        lock.withLock {
            let result = (latest, ended)
            latest = nil
            return result
        }
    }
}

func frameClock() -> Double {
    Double(clock_gettime_nsec_np(CLOCK_MONOTONIC)) / 1_000_000_000
}

struct PreparedFrame {
    let body: [String:Any]
    let image: CGImage?

    static func decode(_ raw:Data, preview:String, session:String) -> PreparedFrame {
        guard var body=(try? JSONSerialization.jsonObject(with:raw)) as? [String:Any],
              body["preview_id"] as? String==preview,
              body["session_id"] as? String==session else {
            return PreparedFrame(body:[:],image:nil)
        }
        guard body["status"] as? String=="frame" else {
            return PreparedFrame(body:body,image:nil)
        }
        guard let width=body["width"] as? Int, let height=body["height"] as? Int,
              width>0,height>0,width<=16384,height<=16384,width*height<=32_000_000,
              let mime=body["mime_type"] as? String, ["image/png","image/jpeg"].contains(mime),
              let encoded=body["data"] as? String, encoded.utf8.count<=11_184_812,
              let bytes=Data(base64Encoded:encoded), bytes.count<=8*1024*1024,
              let source=CGImageSourceCreateWithData(bytes as CFData,nil),
              CGImageSourceGetCount(source)==1,
              let cg=CGImageSourceCreateImageAtIndex(source,0,[kCGImageSourceShouldCacheImmediately:true] as CFDictionary), cg.width==width,cg.height==height else {
            body.removeValue(forKey:"data")
            return PreparedFrame(body:body,image:nil)
        }
        body.removeValue(forKey:"data")
        return PreparedFrame(body:body,image:cg)
    }
}

final class PreviewCanvas: NSView {
    var image: NSImage?
    var pixels = NSSize.zero
    var viewport = NSSize.zero
    var cursor: NSPoint?
    var message = "Waiting for the selected source."
    override var isFlipped: Bool { true }

    override func draw(_ dirtyRect: NSRect) {
        NSColor.windowBackgroundColor.setFill()
        bounds.fill()
        guard let image = image, pixels.width > 0, pixels.height > 0 else {
            let attributes: [NSAttributedString.Key: Any] = [
                .font:NSFont.systemFont(ofSize:13), .foregroundColor:NSColor.secondaryLabelColor]
            let text = NSAttributedString(string:message, attributes:attributes)
            text.draw(in:bounds.insetBy(dx:16, dy:20))
            return
        }
        let scale = min(bounds.width/pixels.width, bounds.height/pixels.height)
        let size = NSSize(width:pixels.width*scale, height:pixels.height*scale)
        let target = NSRect(x:(bounds.width-size.width)/2, y:(bounds.height-size.height)/2,
                            width:size.width, height:size.height)
        image.draw(in:target, from:.zero, operation:.sourceOver, fraction:1,
                   respectFlipped:true, hints:[.interpolation:NSImageInterpolation.high])
        if let cursor = cursor, viewport.width > 0, viewport.height > 0 {
            NSGraphicsContext.saveGraphicsState()
            target.clip()
            let x = target.minX + cursor.x/viewport.width*target.width
            let y = target.minY + cursor.y/viewport.height*target.height
            let pointer = NSBezierPath()
            pointer.move(to:NSPoint(x:x, y:y))
            pointer.line(to:NSPoint(x:x+4, y:y+16))
            pointer.line(to:NSPoint(x:x+8, y:y+11))
            pointer.line(to:NSPoint(x:x+14, y:y+11))
            pointer.close()
            NSColor.black.setFill(); pointer.fill()
            NSColor.white.setStroke(); pointer.lineWidth=1; pointer.stroke()
            NSGraphicsContext.restoreGraphicsState()
        }
    }
}

final class PreviewPanel: NSPanel {
    override var canBecomeKey: Bool { false }
    override var canBecomeMain: Bool { false }
}

final class Viewer: NSObject, NSApplicationDelegate, NSWindowDelegate {
    let inbox: FrameInbox<PreparedFrame>
    let statusURL: URL
    let parent: pid_t
    let previewID: String
    let sessionID: String
    let canvas = PreviewCanvas()
    var panel: PreviewPanel?
    var timer: Timer?
    var lastStamp: Double = -1
    var lastCapture: Double?
    var expiresAt: Double = 0
    let waiting = "Waiting for a fresh view of the selected source."
    var hasFrame = false
    var ending = false
    var announced = false

    init(status:URL, parent:pid_t, preview:String, session:String, frameFD:Int32 = STDIN_FILENO) {
        inbox=FrameInbox(fd:frameFD) { PreparedFrame.decode($0,preview:preview,session:session) }
        statusURL=status; self.parent=parent
        previewID=preview; sessionID=session
    }
    func status(_ state:String) {
        let temp=statusURL.deletingLastPathComponent().appendingPathComponent(".status.tmp")
        let fd=open(temp.path, O_WRONLY|O_CREAT|O_TRUNC|O_NOFOLLOW, mode_t(0o600))
        guard fd>=0 else { return }
        _=fchmod(fd, mode_t(0o600))
        guard let data=try? JSONSerialization.data(withJSONObject:["status":state,"preview_id":previewID,"session_id":sessionID]) else { _=Darwin.close(fd); return }
        let raw=Array(data)
        let written=raw.withUnsafeBytes { buffer in Darwin.write(fd, buffer.baseAddress, buffer.count) }
        _=Darwin.close(fd)
        if written==raw.count { _=rename(temp.path,statusURL.path) }
        else { _=unlink(temp.path) }
    }
    func applicationDidFinishLaunching(_ notification:Notification) {
        let content=NSRect(x:0,y:0,width:400,height:260)
        let window=PreviewPanel(contentRect:content,
                               styleMask:[.titled,.closable,.resizable,.nonactivatingPanel],
                               backing:.buffered,defer:false)
        panel=window
        window.title="RDC Preview"
        window.delegate=self
        window.isReleasedWhenClosed=false
        window.isFloatingPanel=true
        window.becomesKeyOnlyIfNeeded=true
        window.hidesOnDeactivate=false
        window.level = .floating
        window.collectionBehavior=[.canJoinAllSpaces,.fullScreenAuxiliary]
        window.minSize=NSSize(width:240,height:180)
        window.isMovableByWindowBackground=true
        canvas.autoresizingMask=[.width,.height]
        window.contentView=canvas
        if let screen=NSScreen.main {
            let visible=screen.visibleFrame
            window.setFrameOrigin(NSPoint(x:visible.maxX-window.frame.width-20,
                                          y:visible.maxY-window.frame.height-30))
        }
        inbox.start { [weak self] in self?.tick() }
        tick()
        guard !ending else { return }
        installTimer()
    }
    func installTimer() {
        // Tracking a drag or resize must not suspend expiry or source checks.
        let next = Timer(timeInterval:0.25,repeats:true) { [weak self] _ in self?.tick() }
        RunLoop.main.add(next,forMode:.common)
        RunLoop.main.add(next,forMode:.eventTracking)
        timer=next
    }
    func blank(_ message:String) {
        hasFrame=false
        canvas.image=nil
        canvas.cursor=nil
        canvas.message=message
        canvas.needsDisplay=true
    }
    func tick() {
        guard !ending else { return }
        guard getppid()==parent && kill(parent,0)==0 else { finish(); return }
        let packet = inbox.take()
        guard !packet.ended else { finish(); return }
        consume(packet.value,now:Date().timeIntervalSince1970,uptime:frameClock())
    }
    func consume(_ packet:PreparedFrame?, now:Double, uptime:Double) {
        if hasFrame && (uptime >= expiresAt || abs(now-lastStamp) >= 3) {
            blank(waiting)
        }
        guard let packet=packet else { return }
        let body=packet.body
        guard body["preview_id"] as? String==previewID,
              body["session_id"] as? String==sessionID else {
            blank("The selected source could not be confirmed."); return
        }
        if body["status"] as? String=="closed" { finish(); return }
        if body["status"] as? String=="waiting" { blank(waiting); return }
        guard body["status"] as? String=="frame" else {
            blank(body["status"] as? String=="permission_required"
                  ? "Capture permission needs attention. Use RDC owner setup to verify the capture helper. This viewer grants no permissions."
                  : "The selected source is unavailable. Work continues when this view closes.")
            return
        }
        guard let stamp=body["updated_at"] as? Double, stamp.isFinite,
              now-stamp < 3, stamp-now < 3 else {
            blank("Waiting for a fresh view of the selected source."); return
        }
        let deadline:Double
        if body["capture_monotonic"] != nil {
            guard let start=body["capture_monotonic"] as? Double, start.isFinite,
                  start >= 0, start <= uptime, uptime-start < 3 else {
                blank(waiting); return
            }
            if let last=lastCapture, start <= last { return }
            lastCapture=start
            deadline=start+3
        } else {
            // Older workers supply wall time only. Do not renew an old frame
            // after a small clock correction or downgrade an upgraded stream.
            guard lastCapture == nil else { blank(waiting); return }
            guard stamp > lastStamp || now < lastStamp-3 else { return }
            deadline=uptime+3-abs(now-stamp)
        }
        guard let cg=packet.image,
              let viewport=body["viewport"] as? [String:Double],
              let vw=viewport["width"], let vh=viewport["height"],
              vw.isFinite,vh.isFinite,vw>0,vh>0,vw<=16384,vh<=16384 else {
            blank("The selected preview image is invalid."); return
        }
        let width=cg.width, height=cg.height
        canvas.image=NSImage(cgImage:cg,size:NSSize(width:width,height:height))
        canvas.pixels=NSSize(width:width,height:height)
        canvas.viewport=NSSize(width:vw,height:vh)
        canvas.cursor=nil
        if let cursor=body["cursor"] as? [String:Double],
           let x=cursor["x"], let y=cursor["y"], x.isFinite,y.isFinite,
           x>=0,y>=0,x<vw,y<vh {
            canvas.cursor=NSPoint(x:x,y:y)
        }
        lastStamp=stamp; expiresAt=deadline; hasFrame=true
        canvas.needsDisplay=true
        if !announced {
            announced = true
            panel?.orderFrontRegardless()
            status("open")
        }
    }
    func finish() {
        guard !ending else { return }
        ending = true
        timer?.invalidate()
        status("closed")
        NSApplication.shared.terminate(nil)
    }
    func windowWillClose(_ notification:Notification) { finish() }
    func applicationWillTerminate(_ notification:Notification) { status("closed") }
}

@main
struct DesktopPreviewMain {
    static func main() {
        let args=CommandLine.arguments
        guard args.count==5, let parent=Int32(args[2]), parent>1,
              UUID(uuidString:args[3]) != nil else { exit(2) }
        let status=URL(fileURLWithPath:args[1])
        let directory=status.deletingLastPathComponent()
        var info=stat()
        var address=sockaddr()
        var addressLength=socklen_t(MemoryLayout<sockaddr>.size)
        guard getsockname(STDIN_FILENO,&address,&addressLength)==0,
              address.sa_family==sa_family_t(AF_UNIX),
              status.path.hasPrefix("/"), status.lastPathComponent=="status.json",
              directory.lastPathComponent==args[3],
              directory.deletingLastPathComponent().lastPathComponent=="desktop-preview-helper",
              isCanonicalDirectory(directory),
              lstat(directory.path,&info)==0,(info.st_mode&S_IFMT)==S_IFDIR,
              info.st_uid==getuid(),(info.st_mode&0o077)==0 else { exit(2) }
        guard getppid()==parent && kill(parent,0)==0 else { return }
        let app=NSApplication.shared
        app.setActivationPolicy(.accessory)
        let viewer=Viewer(status:status,parent:parent,preview:args[3],session:args[4])
        app.delegate=viewer
        withExtendedLifetime(viewer) { app.run() }
    }
}
