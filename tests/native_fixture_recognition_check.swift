import Foundation

@main struct RecognitionCheck {
    static func main() {
        var checks=0
        func check(_ value:@autoclosure ()->Bool,_ label:String) {
            checks+=1
            guard value() else { print("FAIL "+label);exit(1) }
        }
        for _ in 0..<2 {
            var tracker=RDCFixtureRecognitionAccounting()
            let epoch=UUID()
            let first=tracker.reserve(epoch:epoch)!
            check(tracker.report.inFlight==1,"first delivery reserved")
            check(tracker.reserve(epoch:epoch)==nil,"no simultaneous second reservation")
            var foreign=RDCFixtureRecognitionAccounting()
            let foreignTicket=foreign.reserve(epoch:UUID())!
            check(!tracker.finish(ticket:foreignTicket,outcome:.miss),"foreign epoch cannot settle")
            check(tracker.report.inFlight==1,"foreign completion retains pending")
            check(tracker.finish(ticket:first,outcome:.calibration),"calibration settled")
            check(!tracker.finish(ticket:first,outcome:.miss),"duplicate completion rejected")
            for outcome:RDCFixtureRecognitionOutcome in [.miss,.decoded(.verified),.decoded(.expiredOnObservation),.decoded(.noncurrent),.decoded(.rejectedClosed),.invalidAge] {
                let ticket=tracker.reserve(epoch:epoch)!
                check(tracker.report.inFlight==1,"delivery reserved")
                check(!tracker.finish(ticket:first,outcome:.miss),"stale same epoch ticket rejected")
                check(tracker.finish(ticket:ticket,outcome:outcome),"unique outcome settled")
            }
            let pending=tracker.reserve(epoch:epoch)!
            check(tracker.report.inFlight==1,"pending at stop")
            tracker.revoke()
            tracker.revoke()
            check(!tracker.finish(ticket:pending,outcome:.decoded(.verified)),"late completion rejected")
            check(tracker.reserve(epoch:epoch)==nil,"closed accounting cannot restart")
            let r=tracker.report
            check(r.calibration==1 && r.miss==1 && r.verified==1 && r.late==1 && r.noncurrent==1 && r.rejectedClosed==1,"all six sampled outcomes counted once")
            check(r.sampled==6 && r.invalidAge==1 && r.revoked==1 && r.inFlight==0,"terminal recognition reconciliation")
            check(r.reconciles(delivered:8) && !r.reconciles(delivered:7),"exact delivered denominator")
        }
        // Actual ledger verdicts, including report-first expiry.
        let ledger=RDCFixtureFeedbackLedger()
        check(ledger.activate(),"ledger active")
        var tracker=RDCFixtureRecognitionAccounting()
        let epoch=UUID()
        let a=ledger.issue(at:0)!
        check(ledger.markRendered(a),"render")
        let ta=tracker.reserve(epoch:epoch)!
        check(tracker.report.inFlight==1,"reserve")
        check(tracker.finish(ticket:ta,outcome:.decoded(ledger.observeVerdict(a,at:300_000_000))),"inclusive verified")
        let b=ledger.issue(at:400_000_000)!
        check(ledger.markRendered(b),"render second")
        let tb=tracker.reserve(epoch:epoch)!
        check(tracker.report.inFlight==1,"reserve second")
        check(ledger.report(at:700_000_001).expired==1,"report-first expiry")
        check(tracker.finish(ticket:tb,outcome:.decoded(ledger.observeVerdict(b,at:700_000_002))),"noncurrent after report")
        let c=ledger.issue(at:800_000_000)!
        check(ledger.markRendered(c),"render third")
        let tc=tracker.reserve(epoch:epoch)!
        check(tracker.report.inFlight==1,"reserve third")
        check(tracker.finish(ticket:tc,outcome:.decoded(ledger.observeVerdict(c,at:1_100_000_001))),"late on observation")
        ledger.close(at:1_100_000_002);tracker.revoke()
        let r=tracker.report,f=ledger.report(at:1_100_000_003)
        check(r.verified==UInt64(f.verified) && r.late==UInt64(f.lateObserved) && r.noncurrent==UInt64(f.noncurrentObservations),"ledger and recognition verdicts reconcile")
        check(r.reconciles(delivered:3),"complete terminal ledger")
        print("PASS assertions=\(checks) synthetic_recognition_accounting=true physical=false")
    }
}
