import Foundation
import CoreMedia
import CoreVideo
import CoreGraphics
import CoreImage
import ImageIO

func sample(_ sequence: Int64, pixels supplied: CVPixelBuffer? = nil,
            width: Int = 64, height: Int = 48) -> CMSampleBuffer {
    var pixels = supplied
    if pixels == nil {
        precondition(CVPixelBufferCreate(kCFAllocatorDefault, width, height,
            kCVPixelFormatType_32BGRA, nil, &pixels) == kCVReturnSuccess)
    }
    var description: CMVideoFormatDescription?
    precondition(CMVideoFormatDescriptionCreateForImageBuffer(
        allocator: kCFAllocatorDefault, imageBuffer: pixels!,
        formatDescriptionOut: &description) == noErr)
    var timing = CMSampleTimingInfo(duration: CMTime(value: 1, timescale: 60),
        presentationTimeStamp: CMTime(value: sequence, timescale: 60),
        decodeTimeStamp: .invalid)
    var result: CMSampleBuffer?
    precondition(CMSampleBufferCreateReadyWithImageBuffer(
        allocator: kCFAllocatorDefault, imageBuffer: pixels!,
        formatDescription: description!, sampleTiming: &timing,
        sampleBufferOut: &result) == noErr)
    return result!
}

@main struct FixtureStreamCheck {
    static func main() throws {
        var now: UInt64 = 1_000_000_000
        let gate = RDCFixtureFrameGate(clock: { now }, ticksToNanoseconds: { Double($0) })
        var count = 0
        func check(_ condition: @autoclosure () -> Bool, _ name: String) {
            count += 1
            if !condition() {
                FileHandle.standardError.write(Data("FAIL \(name)\n".utf8))
                exit(1)
            }
        }
        let token = gate.begin()
        let a = sample(1)
        let b = sample(2)
        func complete(_ t: UUID, _ frame: CMSampleBuffer,
                      age: UInt64 = 10_000_000, orientation: Int = 1) -> RDCFixtureAdmission {
            gate.offer(t, sample: frame, status: .complete,
                       displayTicks: now-age, orientation: orientation)
        }
        check(complete(token,a) == .accepted, "complete current sample")
        check(gate.offer(token,sample:a,status:.idle,displayTicks:nil,orientation:nil) == .ignored,
              "idle does not invent a frame")
        check(complete(token,b) == .accepted, "new complete sample supersedes")
        check(gate.metrics(token)?.superseded == 1, "superseded frame counted")
        let delivered = gate.take(token)
        check(delivered?.frame.pixelBuffer === CMSampleBufferGetImageBuffer(b), "same pixel reference")
        check(delivered?.orientation == .up, "verified orientation")
        check(delivered?.displayAgeNS == 10_000_000, "display timestamp latency measured")
        now += 30_000_000
        check(gate.recognitionAge(token, frame: delivered!) == 40_000_000, "full display-to-recognition age")
        now += 46_000_000
        check(gate.recognitionAge(token, frame: delivered!) == 86_000_000, "over-budget recognition reported")

        check(gate.take(token) == nil, "no repeated frame")
        check(complete(token,a) == .dropped, "older presentation timestamp dropped")
        check(complete(token,sample(3),age:50_000_001) == .dropped, "old display age refused")
        check(gate.metrics(token)?.late == 1, "late capture counted")
        check(complete(token,sample(4),age:50_000_000) == .accepted, "exact capture age boundary")
        check(gate.take(token) != nil, "exact delivery age boundary")
        check(complete(token,sample(5),age:40_000_000) == .accepted, "fresh before queue delay")
        now += 10_000_001
        check(gate.take(token) == nil, "capture plus residence exceeds budget")
        check(gate.metrics(token)?.late == 2, "late delivery counted")
        check(complete(token,sample(6)) == .accepted, "valid before geometry change")
        check(complete(token,sample(7,width:128,height:48)) == .revoked, "size change revokes epoch")
        check(gate.recognitionAge(token, frame: delivered!) == nil, "revoked recognition cannot be reported")
        check(gate.take(token) == nil && complete(token,sample(8)) == .revoked,
              "geometry change clears frame and fences producer")
        let second = gate.begin()
        check(complete(second,sample(1)) == .accepted, "fresh session after explicit begin")
        check(complete(token,sample(9)) == .revoked, "old callback cannot publish")
        check(gate.offer(second,sample:sample(2),status:.complete,
                        displayTicks:now+1,orientation:1) == .revoked, "future display timestamp refused")
        check(gate.take(second) == nil, "malformed metadata clears buffer")
        for status in [RDCFixtureFrameStatus.blank,.suspended,.stopped,.unknown] {
            let t = gate.begin()
            check(complete(t,sample(1)) == .accepted, "valid before discontinuity")
            check(gate.offer(t,sample:a,status:status,displayTicks:nil,orientation:nil) == .revoked,
                  "unsafe status invalidates producer")
            check(gate.take(t) == nil && complete(t,sample(2)) == .revoked, "late callback fenced")
        }
        let third = gate.begin()
        check(complete(third,sample(1)) == .accepted, "valid before rotation")
        check(complete(third,sample(2),orientation:6) == .revoked, "orientation change invalidates")
        let fourth = gate.begin()
        check(gate.offer(fourth,sample:sample(1),status:.complete,
                        displayTicks:nil,orientation:1) == .revoked, "missing timestamp refused")
        let fifth = gate.begin()
        check(complete(fifth,sample(1)) == .accepted, "valid before explicit stop")
        gate.invalidate(fifth)
        check(gate.take(fifth) == nil, "stop clears pending")
        check(complete(fifth,sample(2)) == .revoked, "stop fences callbacks")

        // QA-003: all complete offers and all accepted frames reconcile
        // independently, even when stop, invalid metadata or clock revokes.
        func accounted(_ m:RDCFixtureStreamMetrics)->Bool {
            m.complete==m.accepted+m.dropped+m.admissionLate+m.admissionRevoked &&
            m.accepted==m.delivered+m.superseded+m.deliveryLate+m.deliveryRevoked+m.pending &&
            m.late==m.admissionLate+m.deliveryLate
        }
        check(gate.metrics(fifth)?.deliveryRevoked==1 && gate.metrics(fifth)?.pending==0,
              "explicit stop accounts accepted unread frame")
        check(accounted(gate.metrics(fifth)!),"stop accounting reconciles")
        gate.invalidate(fifth)
        check(gate.metrics(fifth)?.deliveryRevoked==1,"repeated stop does not count twice")
        for source in [RDCFixtureTimeSource.displayTime,.callbackReceipt] {
            let g=RDCFixtureFrameGate(timeSource:source,clock:{now},ticksToNanoseconds:{Double($0)})
            func submit(_ t:UUID,_ seq:Int64,_ age:UInt64=10_000_000,
                        _ orientation:Int=1)->RDCFixtureAdmission {
                g.offer(t,sample:sample(seq),status:.complete,
                        displayTicks:source == .displayTime ? now-age : nil,
                        callbackTicks:source == .callbackReceipt ? now-age : nil,orientation:orientation)
            }
            let t=g.begin()
            check(submit(t,1) == .accepted && submit(t,2) == .accepted,"two admitted offers")
            check(accounted(g.metrics(t)!) && g.metrics(t)?.pending==1 &&
                  g.metrics(t)?.superseded==1,"pending/superseded accounting")
            check(submit(t,3,50_000_001) == .dropped,"late admission separate")
            now += 45_000_001
            check(g.take(t)==nil,"late delivery separate")
            let m=g.metrics(t)!
            check(accounted(m) && m.admissionLate==1 && m.deliveryLate==1 &&
                  m.maximumDeliveryAgeNS==0 && m.maximumDeliveryAttemptAgeNS==55_000_001,
                  "late-only attempted maximum retained, no successful sample")
            check(submit(t,4) == .accepted,"fresh after late delivery")
            check(g.take(t) != nil,"fresh delivered")
            check(g.metrics(t)?.maximumDeliveryAgeNS==10_000_000 &&
                  g.metrics(t)?.maximumDeliveryAttemptAgeNS==55_000_001,"success and attempt maxima separated")
            check(submit(t,5) == .accepted && submit(t,6,10_000_000,6) == .revoked,
                  "invalid geometry revokes pending frame")
            check(accounted(g.metrics(t)!) && g.metrics(t)?.admissionRevoked==1 &&
                  g.metrics(t)?.deliveryRevoked==1,"invalid admission and pending revocation reconcile")
            let t2=g.begin()
            check(submit(t2,1) == .accepted,"fresh epoch")
            now -= 20_000_000
            check(g.take(t2)==nil && !g.isActive(t2),"clock reversal revokes accepted frame")
            check(accounted(g.metrics(t2)!) && g.metrics(t2)?.deliveryRevoked==1,
                  "unmeasurable delivery reconciles")
            now += 20_000_000
        }

        // QA-004: a real local slot residence timeout is ordinary frame loss,
        // not a capture revocation. Recovery must not require a new epoch.
        for source in [RDCFixtureTimeSource.displayTime,.callbackReceipt] {
            let g=RDCFixtureFrameGate(timeSource:source)
            let t=g.begin()
            func submit(_ seq:Int64)->RDCFixtureAdmission {
                let buffer=sample(seq)
                let tick=mach_absolute_time()
                return g.offer(t,sample:buffer,status:.complete,
                    displayTicks:source == .displayTime ? tick:nil,
                    callbackTicks:source == .callbackReceipt ? tick:nil,orientation:1)
            }
            check(submit(1) == .accepted,"QA004 initial slot offer")
            Thread.sleep(forTimeInterval:0.075)
            check(g.take(t)==nil,"QA004 expired slot dropped")
            check(g.isActive(t),"QA004 ordinary slot expiry keeps capture active")
            let metrics=g.metrics(t)!
            check(metrics.deliveryLate==1 && metrics.deliveryRevoked==0 &&
                  metrics.deliveryAttemptAgeSamples==1 &&
                  metrics.maximumDeliveryAttemptAgeNS>50_000_000 &&
                  accounted(metrics),"QA004 expiry retains measured disposition")
            check(submit(2) == .accepted && g.take(t) != nil,"QA004 fresh frame recovers")
        }

        // The older OS callback has no proven display-time clock. Its
        // metrics must remain explicitly receipt-only, never capture latency.
        let receipt = RDCFixtureFrameGate(timeSource:.callbackReceipt,
            clock:{now},ticksToNanoseconds:{Double($0)})
        let receiptToken=receipt.begin()
        let callbackEntry=now-20_000_000
        check(receipt.offer(receiptToken,sample:sample(1),status:.complete,
                           displayTicks:nil,callbackTicks:callbackEntry,orientation:1) == .accepted,
              "receipt-only callback admitted using actual callback entry")
        check(receipt.metrics(receiptToken)?.maximumAdmissionAgeNS==20_000_000,
              "pre-admission lock and metadata delay included")
        now += 12_000_000
        let receiptFrame=receipt.take(receiptToken)!
        check(receiptFrame.displayAgeNS == nil && receiptFrame.referenceAgeNS == 32_000_000,
              "receipt age includes callback-to-gate delay and cannot masquerade as display age")
        check(receipt.metrics(receiptToken)?.timeSource == .callbackReceipt,
              "receipt metrics carry their clock provenance")
        now += 22_000_000
        check(receipt.recognitionAge(receiptToken,frame:receiptFrame)==54_000_000,
              "actual callback entry to recognition timing")
        check(receipt.offer(receiptToken,sample:sample(2),status:.complete,
                           displayTicks:now,callbackTicks:now,orientation:1) == .revoked,
              "ambiguous mixed timestamp origin refused")
        let missingReceipt=receipt.begin()
        check(receipt.offer(missingReceipt,sample:sample(1),status:.complete,
                            displayTicks:nil,orientation:1) == .revoked,
              "missing callback entry must not be invented")
        let futureReceipt=receipt.begin()
        check(receipt.offer(futureReceipt,sample:sample(1),status:.complete,
                            displayTicks:nil,callbackTicks:now+1,orientation:1) == .revoked,
              "future callback entry refused")
        let staleReceipt=receipt.begin()
        check(receipt.offer(staleReceipt,sample:sample(1),status:.complete,
                            displayTicks:nil,callbackTicks:now-50_000_001,orientation:1) == .dropped,
              "stale callback dropped before processing")
        check(receipt.metrics(staleReceipt)?.late==1,"stale callback accounted")
        check(receipt.offer(staleReceipt,sample:sample(2),status:.complete,
                            displayTicks:nil,callbackTicks:now-50_000_000,orientation:1) == .accepted,
              "exact callback age boundary")
        check(receipt.take(staleReceipt)?.referenceAgeNS==50_000_000,"exact delivery boundary")
        let mixedDisplay=gate.begin()
        check(gate.offer(mixedDisplay,sample:sample(1),status:.complete,
                         displayTicks:now,callbackTicks:now,orientation:1) == .revoked,
              "display route rejects mixed callback clock")

        // An actual Vision barcode pass against an app-generated calibration
        // marker. Only the fixed non-sensitive fixture value may be reported.
        let marker = try RDCFixtureMarker.image(scale: 12)
        let rendered = CIContext().createCGImage(marker, from: marker.extent)!
        let result = try RDCFixtureMarker.recognize(image: rendered)
        check(result.matched, "recognizes the actual fixture calibration marker")
        check(result.processingMS >= 0, "vision stage timing")
        let wrong = CIFilter(name: "CIQRCodeGenerator", parameters:
            ["inputMessage": Data("UNRELATED".utf8)])!.outputImage!
            .transformed(by: CGAffineTransform(scaleX: 12, y: 12))
        let wrongImage = CIContext().createCGImage(wrong, from: wrong.extent)!
        let unrelated = try RDCFixtureMarker.recognize(image: wrongImage)
        check(!unrelated.matched, "unrelated payload does not pass")
        var warm = [Double]()
        for _ in 0..<30 {
            let measured = try RDCFixtureMarker.recognize(image: rendered)
            check(measured.matched, "warm calibration marker verified")
            warm.append(measured.processingMS)
        }
        warm.sort()
        print(String(format:"warm_vision_samples=%d p50_ms=%.3f p95_ms=%.3f max_ms=%.3f",
              warm.count, (warm[14]+warm[15])/2, warm[28], warm.last!))
        // Exercise the same CVPixelBuffer Vision entry point as the capture
        // sink, rather than extrapolating only from the CGImage overload.
        let side = Int(marker.extent.width) + 96
        var buffer: CVPixelBuffer?
        precondition(CVPixelBufferCreate(kCFAllocatorDefault, side, side,
            kCVPixelFormatType_32BGRA,
            [kCVPixelBufferIOSurfacePropertiesKey: [:]] as CFDictionary,
            &buffer) == kCVReturnSuccess)
        let canvas = CGRect(x:0,y:0,width:side,height:side)
        let white = CIImage(color:CIColor.white).cropped(to:canvas)
        let composed = marker.transformed(by:CGAffineTransform(translationX:48,y:48))
            .composited(over:white).cropped(to:canvas)
        CIContext().render(composed, to:buffer!, bounds:canvas,
                           colorSpace:CGColorSpaceCreateDeviceRGB())
        let pixelWarm = try RDCFixtureMarker.recognize(pixelBuffer:buffer!,orientation:.up)
        check(pixelWarm.matched,"pixel buffer calibration recognized")
        var pixelTimes = [Double]()
        for _ in 0..<30 {
            let r = try RDCFixtureMarker.recognize(pixelBuffer:buffer!,orientation:.up)
            check(r.matched,"warm pixel buffer recognition")
            pixelTimes.append(r.processingMS)
        }
        pixelTimes.sort()
        print(String(format:"warm_pixel_vision_samples=%d p50_ms=%.3f p95_ms=%.3f max_ms=%.3f",
              pixelTimes.count,(pixelTimes[14]+pixelTimes[15])/2,pixelTimes[28],pixelTimes.last!))
        let prepared=try RDCFixtureMarker.prepareCalibration()
        check(prepared.image.width>0 && prepared.image.height>0,"shared preparation creates calibration")
        check(prepared.elapsedMS>=0,"preparation measured separately")
        print("PASS assertions=\(count) actual_vision_fixture=true")
        print(String(format:"fixture_vision_ms=%.3f",result.processingMS))
        print("PHYSICAL_CAPTURE=false DEVICE_INPUT=false")
    }
}
