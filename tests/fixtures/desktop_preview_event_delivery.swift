
@main
struct EventPreviewQualification {
    final class Probe: @unchecked Sendable {
        let inbox: FrameInbox<Data>
        var received: [Data] = []
        var arrivals: [UInt64] = []
        var callbackCount = 0
        var ended = false
        init(_ inbox: FrameInbox<Data>) { self.inbox = inbox }
        func consume(event: Bool = false) {
            precondition(Thread.isMainThread)
            if event { callbackCount += 1 }
            let result = inbox.take()
            if result.ended {
                ended = true
                precondition(result.value == nil)
            }
            if let value = result.value {
                received.append(value)
                arrivals.append(DispatchTime.now().uptimeNanoseconds)
            }
        }
    }
    final class Stamp: @unchecked Sendable {
        private let lock = NSLock()
        private var value: UInt64 = 0
        func set() { lock.withLock { value = DispatchTime.now().uptimeNanoseconds } }
        func get() -> UInt64 { lock.withLock { value } }
    }
    static func pair() -> (Int32, Int32) {
        var descriptors: [Int32] = [-1,-1]
        precondition(Darwin.socketpair(AF_UNIX, SOCK_STREAM, 0, &descriptors) == 0)
        var one: Int32 = 1
        precondition(setsockopt(descriptors[0], SOL_SOCKET, SO_NOSIGPIPE, &one, socklen_t(MemoryLayout<Int32>.size)) == 0)
        return (descriptors[0], descriptors[1])
    }
    static func sendPacket(_ fd: Int32, _ data: Data) {
        let count = UInt32(data.count)
        var frame = Data([UInt8(count >> 24), UInt8((count >> 16) & 255), UInt8((count >> 8) & 255), UInt8(count & 255)])
        frame.append(data)
        frame.withUnsafeBytes { raw in
            guard let ptr = raw.baseAddress else { preconditionFailure("empty fixture frame") }
            var offset = 0
            while offset < raw.count {
                let n = Darwin.send(fd, ptr.advanced(by: offset), raw.count-offset, 0)
                if n < 0 && errno == EINTR { continue }
                precondition(n > 0)
                offset += n
            }
        }
    }
    static func pump(_ mode: RunLoop.Mode = .default, _ seconds: Double = 2, until done: () -> Bool) {
        let limit = DispatchTime.now().uptimeNanoseconds + UInt64(seconds * 1_000_000_000)
        while !done() && DispatchTime.now().uptimeNanoseconds < limit {
            _ = RunLoop.main.run(mode: mode, before: Date().addingTimeInterval(0.005))
        }
        precondition(done(), "fixture deadline")
    }
    static func watchdog(_ probe: Probe, origin: Date) -> Timer {
        let timer = Timer(fire: origin.addingTimeInterval(0.25), interval: 0.25, repeats: true) { [weak probe] _ in probe?.consume() }
        RunLoop.main.add(timer, forMode: .common)
        RunLoop.main.add(timer, forMode: .eventTracking)
        return timer
    }
    static func closePair(_ w: Int32, _ r: Int32, _ probe: Probe) {
        precondition(Darwin.shutdown(w, SHUT_WR) == 0)
        pump { probe.consume(); return probe.ended }
        _ = Darwin.close(w); _ = Darwin.close(r)
    }
    static func eventCheck() {
        let (w,r) = pair()
        let probe = Probe(FrameInbox(fd:r, decode:{$0}))
        let data = Data([17])
        // A deadline source keeps the tracking run loop alive without polling.
        let sentinel = Timer(timeInterval: 3, repeats: false) { _ in }
        RunLoop.main.add(sentinel, forMode:.eventTracking)
        probe.inbox.start { [weak probe] in probe?.consume(event:true) }
        probe.inbox.start { preconditionFailure("duplicate start changed callback") }
        sendPacket(w,data)
        pump(.eventTracking) { probe.received.count == 1 }
        precondition(probe.received == [data])
        precondition(probe.callbackCount == 1)
        precondition(Darwin.shutdown(w,SHUT_WR) == 0)
        pump(.eventTracking) { probe.ended }
        precondition(probe.received.count == 1)
        sentinel.invalidate()
        _=Darwin.close(w);_=Darwin.close(r)
    }
    static func burstCheck() {
        // The headless test needs an active default-mode run-loop source.
        // This timer does not consume or signal frames.
        let sentinel = Timer(timeInterval: 8, repeats: false) { _ in }
        RunLoop.main.add(sentinel, forMode: .default)
        defer { sentinel.invalidate() }
        let (w,r) = pair()
        let gate = DispatchSemaphore(value:0)
        let reached = DispatchSemaphore(value:0)
        let probe = Probe(FrameInbox(fd:r, decode:{ data in
            if data == Data([255]) {
                reached.signal()
                precondition(gate.wait(timeout:.now()+3) == .success)
            }
            return data
        }))
        probe.inbox.start { [weak probe] in probe?.consume(event:true) }
        for n in 1...64 { sendPacket(w, Data([UInt8(n)])) }
        sendPacket(w,Data([255]))
        // Arrival inside sentinel decode establishes all preceding publications,
        // with the main run loop deliberately not consuming them.
        precondition(reached.wait(timeout:.now()+2) == .success)
        pump { probe.received.count == 1 }
        precondition(probe.received == [Data([64])])
        precondition(probe.callbackCount == 1)
        gate.signal()
        pump { probe.received.count == 2 }
        precondition(probe.received == [Data([64]),Data([255])])
        precondition(probe.callbackCount == 2)
        closePair(w,r,probe)
    }
    static func one(_ route: String, _ trial: Int, _ offset: Int) -> [String:Any] {
        let (w,r)=pair()
        let probe = Probe(FrameInbox(fd:r,decode:{$0}))
        let stamp = Stamp()
        let data = Data([UInt8(trial), 0x61, 0x42, 0])
        if route == "event" { probe.inbox.start { [weak probe] in probe?.consume(event:true) } }
        else { probe.inbox.start() }
        let origin = Date()
        let timer=watchdog(probe, origin: origin)
        // Explicit phase scheduling avoids GCD timer coalescing. The same
        // short synthetic packet is written in both arms.
        let sender = Timer(fire: origin.addingTimeInterval(Double(offset)/1000), interval: 0, repeats: false) { _ in
            stamp.set()
            sendPacket(w,data)
        }
        RunLoop.main.add(sender, forMode: .default)
        pump { probe.received.count == 1 }
        sender.invalidate()
        timer.invalidate()
        precondition(probe.received == [data])
        let start=stamp.get()
        precondition(start>0 && probe.arrivals[0]>=start)
        let elapsed=Double(probe.arrivals[0]-start)/1_000_000
        let usedCallback=probe.callbackCount>0
        closePair(w,r,probe)
        return ["route":route,"trial":trial,"offset_ms":offset,"elapsed_ms":elapsed,"correct":true,"callback_observed":usedCallback]
    }
    static func main() throws {
        eventCheck()
        burstCheck()
        var rows: [[String:Any]]=[]
        let offsets=[10,45,90,135,180,225]
        let trials = CommandLine.arguments.contains("--correctness-only") ? 0 : 30
        for i in 0..<trials {
            let offset=offsets[i % offsets.count]
            for route in (i%2 == 0 ? ["poll","event"] : ["event","poll"]) {
                rows.append(one(route,i,offset))
            }
        }
        let result: [String:Any] = ["scope":"synthetic packet write to main-thread consumption; no physical display timing", "checks":["event_tracking_without_polling":true,"duplicate_start":true,"eof_notification":true,"bounded_latest_burst":true,"post_drain_progress":true], "rows":rows]
        print(String(decoding:try JSONSerialization.data(withJSONObject:result,options:[.sortedKeys]),as:UTF8.self))
    }
}
