import Foundation
import CoreMedia
import CoreVideo
import CoreImage
import ImageIO

private func sample(_ sequence: Int64, pixels: CVPixelBuffer,
                    description: CMVideoFormatDescription) -> CMSampleBuffer {
    var timing = CMSampleTimingInfo(duration:CMTime(value:1,timescale:60),
        presentationTimeStamp:CMTime(value:sequence,timescale:60),decodeTimeStamp:.invalid)
    var buffer: CMSampleBuffer?
    precondition(CMSampleBufferCreateReadyWithImageBuffer(allocator:kCFAllocatorDefault,
        imageBuffer:pixels,formatDescription:description,sampleTiming:&timing,
        sampleBufferOut:&buffer) == noErr)
    return buffer!
}

private enum LoadMode:String,CaseIterable {
    case normal, schedulerDelay, boundedCompute
}

private struct RecognitionSample {
    let sequence:Int64
    let match:Bool
    let processingMS:Double
    let ageMS:Double
    let queueMS:Double
    let injectedDelayMS:Double
    let recognitionWallMS:Double
}

private final class Consumer: @unchecked Sendable {
    private let gate: RDCFixtureFrameGate
    private let epoch: UUID
    private let mode: LoadMode
    private let queue = DispatchQueue(label:"rdc.fixture.load.vision",qos:.userInitiated)
    private let lock = NSLock()
    private var results = [RecognitionSample]()
    private var failures = 0
    private var wake: DispatchSourceUserDataAdd!
    init(gate:RDCFixtureFrameGate,epoch:UUID,mode:LoadMode) {
        self.gate=gate;self.epoch=epoch;self.mode=mode
        wake=DispatchSource.makeUserDataAddSource(queue:queue)
        wake.setEventHandler { [weak self] in self?.consume() }
        wake.resume()
    }
    func signal() { wake.add(data:1) }
    private func consume() {
        guard let frame=gate.take(epoch) else {return}
        let taken=DispatchTime.now().uptimeNanoseconds
        switch mode {
        case .normal: break
        case .schedulerDelay: Thread.sleep(forTimeInterval:0.045)
        case .boundedCompute:
            // Host benchmark only: elapsed-time-bounded synthetic contention.
            // Do not substitute this for the scheduler-delay case.
            let deadline=taken+45_000_000
            while DispatchTime.now().uptimeNanoseconds<deadline {}
        }
        let beforeVision=DispatchTime.now().uptimeNanoseconds
        do {
            let result=try RDCFixtureMarker.recognize(pixelBuffer:frame.frame.pixelBuffer,
                                                       orientation:frame.orientation)
            guard let age=gate.recognitionAge(epoch,frame:frame) else {return}
            lock.lock()
            results.append(RecognitionSample(
                sequence:frame.frame.presentationTime.value,match:result.matched,
                processingMS:result.processingMS,ageMS:Double(age)/1e6,
                queueMS:Double(frame.referenceAgeNS)/1e6,
                injectedDelayMS:Double(beforeVision-taken)/1e6,
                recognitionWallMS:Double(DispatchTime.now().uptimeNanoseconds-beforeVision)/1e6))
            lock.unlock()
        } catch {
            lock.lock();failures+=1;lock.unlock()
        }
    }
    func drain() {
        // At most one final fresh sample can remain. The synchronous barrier
        // waits only for this synthetic consumer, never a live device.
        queue.sync { consume() }
        wake.cancel()
        queue.sync {}
    }
    func snapshot() -> ([RecognitionSample],Int) {
        lock.lock();defer{lock.unlock()};return (results,failures)
    }
}

@main struct LoadCheck {
    static func main() throws {
        let image=try RDCFixtureMarker.image(scale:12)
        let side=Int(image.extent.width)+96
        let bounds=CGRect(x:0,y:0,width:side,height:side)
        let white=CIImage(color:CIColor.white).cropped(to:bounds)
        let content=image.transformed(by:CGAffineTransform(translationX:48,y:48))
            .composited(over:white).cropped(to:bounds)
        var pixels:CVPixelBuffer?
        precondition(CVPixelBufferCreate(kCFAllocatorDefault,side,side,kCVPixelFormatType_32BGRA,
            [kCVPixelBufferIOSurfacePropertiesKey:[:]] as CFDictionary,&pixels)==kCVReturnSuccess)
        let immutable=pixels!
        CIContext().render(content,to:immutable,bounds:bounds,colorSpace:CGColorSpaceCreateDeviceRGB())
        var description:CMVideoFormatDescription?
        precondition(CMVideoFormatDescriptionCreateForImageBuffer(allocator:kCFAllocatorDefault,
            imageBuffer:immutable,formatDescriptionOut:&description)==noErr)
        for _ in 0..<3 {
            precondition(try! RDCFixtureMarker.recognize(pixelBuffer:immutable,orientation:.up).matched)
        }
        print("vision_revision=\(RDCFixtureMarker.recognitionRevision) host_only=true")
        for mode in LoadMode.allCases {
            let gate=RDCFixtureFrameGate()
            let epoch=gate.begin()
            let consumer=Consumer(gate:gate,epoch:epoch,mode:mode)
            let frames=120
            var offered=0
            var accepted=0
            let start=DispatchTime.now().uptimeNanoseconds
            for sequence in 1...frames {
                let due=start+UInt64(sequence-1)*16_666_667
                let now=DispatchTime.now().uptimeNanoseconds
                if due>now {Thread.sleep(forTimeInterval:Double(due-now)/1_000_000_000)}
                let buffer=sample(Int64(sequence),pixels:immutable,description:description!)
                offered+=1
                if gate.offer(epoch,sample:buffer,status:.complete,displayTicks:mach_absolute_time(),
                              orientation:1) == .accepted {
                    accepted+=1
                    consumer.signal()
                }
            }
            consumer.drain()
            let (out,failures)=consumer.snapshot()
            let m=gate.metrics(epoch)!
            precondition(failures==0 && !out.isEmpty && out.allSatisfy{$0.match})
            precondition(out.count==Int(m.delivered) && offered==frames && m.accepted==UInt64(accepted))
            precondition(zip(out,out.dropFirst()).allSatisfy{$0.0.sequence<$0.1.sequence})
            precondition(accepted<=offered && out.count<=accepted)
            if mode != .normal {precondition(m.superseded>0,"slow consumer must replace old frames")}
            let ages=out.map{$0.ageMS}.sorted()
            let processing=out.map{$0.processingMS}.sorted()
            let p95Index=max(0,Int(ceil(Double(out.count)*0.95))-1)
            let overBudget=out.filter{$0.ageMS>85}.count
            print("mode=\(mode.rawValue) offered=\(offered) accepted=\(accepted) matched=\(out.count) superseded=\(m.superseded) late=\(m.late) over_85ms=\(overBudget)")
            print(String(format:"host_reference_to_result_p95_ms=%.3f max_ms=%.3f vision_p95_ms=%.3f",
                         ages[p95Index],ages.last!,processing[p95Index]))
            for (name,values) in [("queue",out.map{$0.queueMS}),
                                   ("injected_delay_actual",out.map{$0.injectedDelayMS}),
                                   ("recognition_wall",out.map{$0.recognitionWallMS})] {
                let sorted=values.sorted()
                print(String(format:"phase=%@ p95_ms=%.3f max_ms=%.3f",name,sorted[p95Index],sorted.last!))
            }
            print("recognized_age_85ms_pass=\(overBudget==0) late_delivery_free=\(m.late==0) physical_qualification=false")
            gate.invalidate(epoch)
            precondition(gate.take(epoch)==nil)
            precondition(gate.offer(epoch,sample:sample(121,pixels:immutable,description:description!),
                status:.complete,displayTicks:mach_absolute_time(),orientation:1) == .revoked)
        }
        print("PASS three sustained synthetic host backpressure cases; timing results reported separately; NO PHYSICAL CAPTURE OR INPUT")
    }
}
