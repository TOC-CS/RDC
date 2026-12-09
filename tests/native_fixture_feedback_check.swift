import Foundation
import CoreGraphics
import CoreImage
import CoreVideo

@main struct FixtureFeedbackCheck {
    static func main() throws {
        var count=0
        func check(_ condition:@autoclosure () -> Bool,_ name:String) {
            count+=1
            guard condition() else {print("FAIL \(name)");exit(1)}
        }
        func ns(_ ms:UInt64)->UInt64 {ms*1_000_000}
        let ledger=RDCFixtureFeedbackLedger()
        check(ledger.issue(at:ns(0))==nil,"no challenge before consented capture")
        check(ledger.activate(),"one authorized fixture capture")
        check(!ledger.activate(),"cannot reset active session")
        let first=ledger.issue(at:ns(100))!
        check(RDCFixtureChallenge(payload:first.payload)==first,"strict canonical payload")
        check(RDCFixtureChallenge(payload:first.payload.lowercased())==nil,"noncanonical payload refused")
        check(RDCFixtureChallenge(payload:first.payload+":EXTRA")==nil,"extra fields refused")
        check(RDCFixtureChallenge(payload:"RDC-F2:"+first.nonce.uuidString+":0")==nil,"zero sequence refused")
        check(!ledger.observe(first,at:ns(110)),"unrendered token cannot qualify")
        let alien=RDCFixtureChallenge(nonce:UUID(),sequence:first.sequence)
        check(!ledger.markRendered(alien),"other session cannot mark rendered")
        check(ledger.markRendered(first),"current image ready")
        check(!ledger.observe(alien,at:ns(115)),"other session rejected")
        check(!ledger.observe(first,at:ns(99)),"backward clock rejected")
        check(ledger.observe(first,at:ns(160)),"current challenge verified")
        check(!ledger.observe(first,at:ns(161)),"duplicate frame cannot verify again")
        check(ledger.issue(at:ns(199))==nil,"100 ms issuance cadence")
        let second=ledger.issue(at:ns(200))!
        check(second.sequence==first.sequence+1 && second.nonce==first.nonce,"strictly increasing one-session tokens")
        check(ledger.markRendered(second),"second image ready")
        check(!ledger.observe(first,at:ns(210)),"stale visible challenge cannot qualify")
        check(ledger.issue(at:ns(250))==nil,"no unbounded outstanding challenges")
        check(ledger.observe(second,at:ns(500)),"exact 300 ms boundary")
        let third=ledger.issue(at:ns(501))!
        check(ledger.markRendered(third),"third rendered")
        check(ledger.report(at:ns(802)).expired==1,"missing frame expires without new input")
        check(!ledger.observe(third,at:ns(803)),"expired frame cannot pass")
        let fourth=ledger.issue(at:ns(803))!
        check(ledger.renderFailed(fourth),"explicit renderer failure")
        check(!ledger.markRendered(fourth),"failed token cannot be revived")
        let fifth=ledger.issue(at:ns(903))!
        check(ledger.markRendered(fifth),"fifth rendered")
        ledger.close(at:ns(904))
        check(!ledger.observe(fifth,at:ns(905)),"capture revocation fences pending result")
        check(ledger.issue(at:ns(1003))==nil && !ledger.activate(),"closed capture cannot restart")
        let report=ledger.report(at:ns(1003))
        check(report.issued==5 && report.verified==2 && report.expired==1 &&
              report.renderFailures==1 && report.aborted==1 && report.pending==0,"every issued challenge reconciled")
        check(report.maximumVerifiedNS==ns(300),"maximum not average")
        check(report.throttled==1 && report.busySkipped==1,"unmeasured batches disclosed")
        let late=RDCFixtureFeedbackLedger()
        check(late.activate(),"separate new ledger")
        let challenge=late.issue(at:0)!
        check(challenge.nonce != first.nonce,"session nonce differs")
        check(late.markRendered(challenge),"late challenge rendered")
        check(!late.observe(challenge,at:ns(301)),"one over-budget sample fails")
        check(late.report(at:ns(302)).expired==1 && late.report(at:ns(302)).lateObserved==1,"late result counted once")

        // A single atomic verdict identifies the decoded sample outcome.
        // A report can expire the pending token before a late sample arrives.
        let v=RDCFixtureFeedbackLedger()
        check(v.activate(),"verdict ledger active")
        let a=v.issue(at:100)!
        check(v.observeVerdict(a,at:101) == .noncurrent,"unrendered verdict")
        check(v.markRendered(a),"render a")
        check(v.observeVerdict(a,at:300_000_100) == .verified,"inclusive verdict deadline")
        check(v.observeVerdict(a,at:300_000_101) == .noncurrent,"duplicate verdict")
        let b=v.issue(at:400_000_100)!
        check(v.markRendered(b),"render b")
        check(v.observeVerdict(b,at:700_000_101) == .expiredOnObservation,"one ns over budget verdict")
        let c=v.issue(at:800_000_100)!
        check(v.markRendered(c),"render c")
        check(v.report(at:1_100_000_101).expired==2,"report expires current token")
        check(v.observeVerdict(c,at:1_100_000_102) == .noncurrent,"already expired is noncurrent")
        let d=v.issue(at:1_200_000_100)!
        check(v.markRendered(d),"render d")
        v.close(at:1_200_000_101)
        check(v.observeVerdict(d,at:1_200_000_102) == .rejectedClosed,"closed verdict")
        let totals=v.report(at:1_200_000_103)
        check(totals.verified==1 && totals.lateObserved==1 &&
              totals.noncurrentObservations==3 && totals.expired==2 &&
              totals.aborted==1 && totals.pending==0,"verdict totals exact")
        let marker=try RDCFixtureMarker.challengeImage(first)
        let recognized=try RDCFixtureMarker.recognize(image:marker)
        check(recognized.challenge==first && !recognized.matched,"actual Vision recovers exact challenge, not static calibration")
        let staticMarker=try RDCFixtureMarker.prepareCalibration().image
        let staticResult=try RDCFixtureMarker.recognize(image:staticMarker)
        check(staticResult.matched && staticResult.challenge==nil,"calibration cannot masquerade as action")
        // Exercise the real pixel-buffer path with independently generated
        // unique challenge images. Host time is not physical display latency.
        let context=CIContext()
        var renderTimes=[Double]()
        var visionTimes=[Double]()
        for seq in 1...30 {
            let token=RDCFixtureChallenge(nonce:first.nonce,sequence:UInt64(100+seq))
            let start=DispatchTime.now().uptimeNanoseconds
            let cg=try RDCFixtureMarker.challengeImage(token)
            renderTimes.append(Double(DispatchTime.now().uptimeNanoseconds-start)/1_000_000)
            var pixel:CVPixelBuffer?
            check(CVPixelBufferCreate(kCFAllocatorDefault,cg.width,cg.height,kCVPixelFormatType_32BGRA,
                [kCVPixelBufferIOSurfacePropertiesKey: [:]] as CFDictionary,&pixel)==kCVReturnSuccess,"generated pixel buffer")
            let bounds=CGRect(x:0,y:0,width:cg.width,height:cg.height)
            context.render(CIImage(cgImage:cg),to:pixel!,bounds:bounds,colorSpace:CGColorSpaceCreateDeviceRGB())
            let result=try RDCFixtureMarker.recognize(pixelBuffer:pixel!,orientation:.up)
            check(result.challenge==token && !result.matched,"unique pixel-buffer challenge verified")
            visionTimes.append(result.processingMS)
        }
        renderTimes.sort();visionTimes.sort()
        print(String(format:"host unique QR n=30 render_p95_ms=%.3f render_max_ms=%.3f vision_p95_ms=%.3f vision_max_ms=%.3f",
            renderTimes[28],renderTimes.last!,visionTimes[28],visionTimes.last!))
        print("PASS assertions=\(count) physical_touch=false physical_display=false physical_300ms=false")
    }
}
