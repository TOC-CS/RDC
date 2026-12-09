import Foundation

// Only synthetic own-app challenge IDs are decoded. No arbitrary recognized
// content, touch coordinates, or pixels are returned by the ledger.
struct RDCFixtureChallenge: Equatable {
    let nonce: UUID
    let sequence: UInt64
    var payload: String { "RDC-F2:\(nonce.uuidString):\(sequence)" }

    init(nonce:UUID,sequence:UInt64) {
        precondition(sequence > 0)
        self.nonce=nonce;self.sequence=sequence
    }

    init?(payload:String) {
        guard payload.utf8.count <= 80 else {return nil}
        let parts=payload.split(separator:":",omittingEmptySubsequences:false)
        guard parts.count==3,parts[0]=="RDC-F2",
              let nonce=UUID(uuidString:String(parts[1])),
              let sequence=UInt64(parts[2]),sequence>0 else {return nil}
        self.init(nonce:nonce,sequence:sequence)
        guard self.payload==payload else {return nil}
    }
}

// Atomic outcome for a decoded observation; only verified qualifies locally.
enum RDCFixtureObservationVerdict: Equatable {
    case verified, expiredOnObservation, noncurrent, rejectedClosed
}

struct RDCFixtureFeedbackReport {
    fileprivate(set) var issued=0
    fileprivate(set) var verified=0
    fileprivate(set) var expired=0
    fileprivate(set) var aborted=0
    fileprivate(set) var renderFailures=0
    fileprivate(set) var pending=0
    fileprivate(set) var throttled=0
    fileprivate(set) var busySkipped=0
    fileprivate(set) var noncurrentObservations=0
    fileprivate(set) var lateObserved=0
    fileprivate(set) var maximumVerifiedNS:UInt64=0

    var summary:String {
        """
        Touch receipt → captured challenge (local diagnostic)
        Issued: \(issued) Verified: \(verified) Pending: \(pending)
        Expired: \(expired) Render failures: \(renderFailures) Aborted: \(aborted)
        Unmeasured batches: \(throttled+busySkipped) (cadence/busy)
        Max verified: \(String(format:"%.2f",Double(maximumVerifiedNS)/1e6)) ms
        """
    }
}

// A single bounded challenge in flight. Continuous input accounting does not
// wait for optical feedback. Every issued challenge receives an explicit
// verified, expired, failed or aborted outcome. No stale frame can satisfy
// the current challenge, and an expired sample is never called a success.
final class RDCFixtureFeedbackLedger: @unchecked Sendable {
    private struct Pending {
        let challenge:RDCFixtureChallenge
        let receivedNS:UInt64
        var rendered=false
    }
    private static let cadenceNS:UInt64=100_000_000
    private static let budgetNS:UInt64=300_000_000
    private let lock=NSLock()
    private var nonce:UUID?
    private var closed=false
    private var sequence:UInt64=0
    private var lastIssuedNS:UInt64?
    private var pending:Pending?
    private var counters=RDCFixtureFeedbackReport()

    func activate()->Bool {
        lock.lock();defer{lock.unlock()}
        guard !closed,nonce==nil else{return false}
        nonce=UUID()
        return true
    }

    private func expired(_ value:Pending,at ns:UInt64)->Bool {
        ns>=value.receivedNS && ns-value.receivedNS>Self.budgetNS
    }

    private func expireIfNeeded(at ns:UInt64) {
        if let value=pending,expired(value,at:ns) {
            pending=nil;counters.expired+=1
        }
    }

    func issue(at ns:UInt64)->RDCFixtureChallenge? {
        lock.lock();defer{lock.unlock()}
        guard !closed,let nonce,sequence<UInt64.max,
              lastIssuedNS.map({ns >= $0}) ?? true else{return nil}
        expireIfNeeded(at:ns)
        guard pending==nil else{counters.busySkipped+=1;return nil}
        if let last=lastIssuedNS,ns-last<Self.cadenceNS {
            counters.throttled+=1;return nil
        }
        sequence+=1
        let challenge=RDCFixtureChallenge(nonce:nonce,sequence:sequence)
        pending=Pending(challenge:challenge,receivedNS:ns)
        counters.issued+=1
        lastIssuedNS=ns
        return challenge
    }

    func markRendered(_ challenge:RDCFixtureChallenge)->Bool {
        lock.lock();defer{lock.unlock()}
        guard !closed,var value=pending,value.challenge==challenge,
              !value.rendered else{return false}
        value.rendered=true;pending=value
        return true
    }

    func renderFailed(_ challenge:RDCFixtureChallenge)->Bool {
        lock.lock();defer{lock.unlock()}
        guard !closed,let value=pending,value.challenge==challenge,
              !value.rendered else{return false}
        pending=nil;counters.renderFailures+=1
        return true
    }

    func observe(_ challenge:RDCFixtureChallenge,at ns:UInt64)->Bool {
        observeVerdict(challenge,at:ns) == .verified
    }

    // A report or issue may already have expired a token. Such a later
    // decoded marker is noncurrent, not a second expired-on-observation.
    func observeVerdict(_ challenge:RDCFixtureChallenge,at ns:UInt64)->RDCFixtureObservationVerdict {
        lock.lock();defer{lock.unlock()}
        guard !closed else{return .rejectedClosed}
        guard let value=pending,value.challenge==challenge,value.rendered,
              ns>=value.receivedNS else{counters.noncurrentObservations+=1;return .noncurrent}
        let duration=ns-value.receivedNS
        pending=nil
        if duration>Self.budgetNS {
            counters.expired+=1;counters.lateObserved+=1
            return .expiredOnObservation
        }
        counters.verified+=1
        counters.maximumVerifiedNS=max(counters.maximumVerifiedNS,duration)
        return .verified
    }

    func close(at ns:UInt64) {
        lock.lock();defer{lock.unlock()}
        guard !closed else{return}
        expireIfNeeded(at:ns)
        if pending != nil {pending=nil;counters.aborted+=1}
        closed=true
    }

    func report(at ns:UInt64)->RDCFixtureFeedbackReport {
        lock.lock();defer{lock.unlock()}
        if !closed {expireIfNeeded(at:ns)}
        var result=counters
        result.pending=pending==nil ? 0 : 1
        return result
    }
}
