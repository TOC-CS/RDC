import Foundation

// Owned by the capture adapter's lock. No images, payloads or input IDs.
enum RDCFixtureRecognitionOutcome {
    case calibration, miss, decoded(RDCFixtureObservationVerdict), invalidAge
}

struct RDCFixtureRecognitionReport {
    fileprivate(set) var calibration:UInt64=0
    fileprivate(set) var miss:UInt64=0
    fileprivate(set) var verified:UInt64=0
    fileprivate(set) var late:UInt64=0
    fileprivate(set) var noncurrent:UInt64=0
    fileprivate(set) var rejectedClosed:UInt64=0
    fileprivate(set) var invalidAge:UInt64=0
    fileprivate(set) var revoked:UInt64=0
    fileprivate(set) var inFlight:UInt64=0
    var sampled:UInt64 { calibration+miss+verified+late+noncurrent+rejectedClosed }
    func reconciles(delivered:UInt64)->Bool {
        var remaining=delivered
        for count in [sampled,invalidAge,revoked,inFlight] {
            guard count<=remaining else{return false}
            remaining-=count
        }
        return remaining==0
    }
    var summary:String {
        "Recognition: sampled \(sampled), invalid age \(invalidAge), revoked \(revoked), pending \(inFlight)\nDecoded: verified \(verified), late \(late), noncurrent \(noncurrent), closed \(rejectedClosed)"
    }
}

struct RDCFixtureRecognitionAccounting {
    struct Ticket:Equatable {
        fileprivate let epoch:UUID
        fileprivate let ordinal:UInt64
    }
    private var closed=false
    private var ordinal:UInt64=0
    private var pending:Ticket?
    private(set) var report=RDCFixtureRecognitionReport()

    mutating func reserve(epoch:UUID)->Ticket? {
        guard !closed,pending==nil,ordinal<UInt64.max else{return nil}
        ordinal+=1
        let ticket=Ticket(epoch:epoch,ordinal:ordinal)
        pending=ticket;report.inFlight=1
        return ticket
    }
    mutating func finish(ticket:Ticket,outcome:RDCFixtureRecognitionOutcome)->Bool {
        guard !closed,pending==ticket else{return false}
        pending=nil;report.inFlight=0
        switch outcome {
        case .calibration:report.calibration+=1
        case .miss:report.miss+=1
        case .invalidAge:report.invalidAge+=1
        case .decoded(let verdict):
            switch verdict {
            case .verified:report.verified+=1
            case .expiredOnObservation:report.late+=1
            case .noncurrent:report.noncurrent+=1
            case .rejectedClosed:report.rejectedClosed+=1
            }
        }
        return true
    }
    mutating func revoke() {
        guard !closed else{return}
        if pending != nil {report.revoked+=1}
        pending=nil;report.inFlight=0;closed=true
    }
}
