import Foundation
import CoreMedia
import CoreVideo

// Synthetic app-owned video samples only. No screen capture or device input.
func sample(_ sequence: Int64, width: Int = 64, height: Int = 48,
            existing: CVPixelBuffer? = nil) -> CMSampleBuffer {
    var pixel = existing
    if pixel == nil {
        precondition(CVPixelBufferCreate(kCFAllocatorDefault, width, height,
            kCVPixelFormatType_32BGRA, nil, &pixel) == kCVReturnSuccess)
    }
    var description: CMVideoFormatDescription?
    precondition(CMVideoFormatDescriptionCreateForImageBuffer(
        allocator: kCFAllocatorDefault, imageBuffer: pixel!,
        formatDescriptionOut: &description) == noErr)
    var timing = CMSampleTimingInfo(duration: CMTime(value: 1, timescale: 60),
        presentationTimeStamp: CMTime(value: sequence, timescale: 60),
        decodeTimeStamp: .invalid)
    var result: CMSampleBuffer?
    precondition(CMSampleBufferCreateReadyWithImageBuffer(
        allocator: kCFAllocatorDefault, imageBuffer: pixel!,
        formatDescription: description!, sampleTiming: &timing,
        sampleBufferOut: &result) == noErr)
    return result!
}

@main struct NativeStreamSlotCheck {
    static func main() {
        var now: UInt64 = 1_000_000_000
        let slot = RDCNativeFrameSlot(clock: { now })
        let token = slot.begin()
        let first = sample(1)
        let second = sample(2)
        var count = 0
        func check(_ value: @autoclosure () -> Bool, _ label: String) {
            count += 1
            guard value() else {
                FileHandle.standardError.write(Data("FAIL \(label)\n".utf8))
                exit(1)
            }
        }

        check(slot.take(token) == nil, "empty slot")
        check(slot.offer(token, sample: first), "first admitted")
        check(slot.offer(token, sample: second), "latest replaces unread sample")
        check(slot.metrics(token)?.superseded == 1, "unread sample dropped")
        let frame = slot.take(token)
        check(frame?.presentationTime == CMTime(value: 2, timescale: 60), "latest timestamp")
        check(frame?.pixelBuffer === CMSampleBufferGetImageBuffer(second), "same buffer, no pixel copy")
        check(slot.take(token) == nil, "no repeated consumption")
        check(!slot.offer(token, sample: first), "out of order refused")
        check(!slot.offer(token, sample: second), "duplicate refused")
        check(slot.take(token) == nil, "no replay")
        check(slot.offer(token, sample: sample(3)), "fresh frame accepted")
        now += 50_000_000
        check(slot.take(token) != nil, "freshness exact boundary")
        check(slot.offer(token, sample: sample(4)), "next frame")
        now += 50_000_001
        check(slot.take(token) == nil, "expired sample discarded")
        check(slot.metrics(token)?.expired == 1, "expiry accounted")
        check(slot.offer(token, sample: sample(5)), "fresh before discontinuity")
        slot.invalidate(token)
        check(slot.take(token) == nil, "discontinuity clears retained frame")
        check(!slot.offer(token, sample: sample(6)), "invalidated producer fenced")
        let next = slot.begin()
        check(next != token, "new epoch")
        check(!slot.offer(token, sample: sample(7)), "late old callback refused")
        check(slot.offer(next, sample: sample(1)), "new epoch resets sequence")
        slot.invalidate(token)
        check(slot.take(next) != nil, "old invalidation cannot clear new epoch")
        check(slot.offer(next, sample: sample(2)), "before backward clock")
        now -= 1
        check(slot.take(next) == nil, "clock regression fails closed")
        check(slot.offer(next, sample: sample(3)), "before replacement")
        let replacement = slot.begin()
        check(slot.take(next) == nil && slot.take(replacement) == nil, "replacement drops previous frame")
        check(!slot.offer(next, sample: sample(4)), "previous epoch cannot publish")
        let malformed = sample(5)
        CMSampleBufferInvalidate(malformed)
        check(!slot.offer(replacement, sample: malformed), "invalid sample refused")
        check(slot.take(replacement) == nil, "invalid sample not delivered")
        // Host-only reference exchange; no capture, rendering, decoding,
        // vision, transport or native device input in this timing.
        now = 2_000_000_000
        let bench = slot.begin()
        let pixels = CMSampleBufferGetImageBuffer(sample(0, width: 640, height: 480))!
        let frames = (1...300).map { sample(Int64($0), existing: pixels) }
        var elapsed = [Double]()
        for value in frames {
            let start = DispatchTime.now().uptimeNanoseconds
            check(slot.offer(bench, sample: value), "benchmark frame offered")
            check(slot.take(bench)?.pixelBuffer === pixels, "benchmark buffer identity")
            elapsed.append(Double(DispatchTime.now().uptimeNanoseconds - start) / 1_000_000)
        }
        elapsed.sort()
        print("PASS assertions=\(count) synthetic_host_samples=\(elapsed.count)")
        print(String(format: "slot_publish_take_p50_ms=%.6f p95_ms=%.6f max_ms=%.6f",
            elapsed[elapsed.count / 2], elapsed[284], elapsed.last!))
        print("PHYSICAL_CAPTURE=false INPUT_AUTHORITY=false")
    }
}
