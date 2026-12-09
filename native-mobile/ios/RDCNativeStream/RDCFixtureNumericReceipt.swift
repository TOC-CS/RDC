import Foundation
import Darwin

enum RDCFixtureReceiptRoute:String,Codable {
    case replayKitCallbackEntry="replaykit_callback_entry"
    case screenCaptureKitDisplay="screen_capture_kit_display"
}

enum RDCFixtureReceiptOutcome:String,Codable {
    case stopPending="stop_pending"
    case finished
    case failed
    case systemEnded="system_ended"
    case cancelled
}

// Explicit allowlist of aggregate metrics. Never serialize contact IDs,
// locations, marker payloads, images, private identifiers, or user text.
struct RDCFixtureNumericReceipt:Codable {
    struct Feedback:Codable {
        let issued:Int
        let verified:Int
        let expired:Int
        let aborted:Int
        let renderFailures:Int
        let pending:Int
        let throttled:Int
        let busySkipped:Int
        let noncurrentObservations:Int
        let lateObserved:Int
        let maximumVerifiedNS:UInt64?
        init(_ r:RDCFixtureFeedbackReport) {
            issued=r.issued;verified=r.verified;expired=r.expired
            aborted=r.aborted;renderFailures=r.renderFailures;pending=r.pending
            throttled=r.throttled;busySkipped=r.busySkipped
            noncurrentObservations=r.noncurrentObservations;lateObserved=r.lateObserved
            maximumVerifiedNS=r.verified>0 ? r.maximumVerifiedNS:nil
        }
        var reconciled:Bool {
            guard issued>=0 else{return false}
            var remaining=issued
            for value in [verified,expired,aborted,renderFailures,pending] {
                guard value>=0,value<=remaining else{return false}
                remaining-=value
            }
            return remaining==0
        }
        var valid:Bool {
            reconciled && pending==0 &&
            [throttled,busySkipped,noncurrentObservations,lateObserved].allSatisfy{$0>=0} &&
            lateObserved<=expired &&
            (verified>0 ? (maximumVerifiedNS.map{$0<=300_000_000} ?? false) : maximumVerifiedNS==nil)
        }
    }
    struct Stream:Codable {
        // Optional for canonical recovery of genuine pre-accounting receipts.
        // Every newly constructed stream includes this explicit accounting.
        struct Disposition:Codable {
            let admissionLate:UInt64
            let admissionRevoked:UInt64
            let deliveryLate:UInt64
            let deliveryRevoked:UInt64
            let pending:UInt64
            let admissionAgeSamples:UInt64
            let deliveryAttemptAgeSamples:UInt64
            let maximumDeliveryAttemptAgeNS:UInt64?
            init(_ m:RDCFixtureStreamMetrics) {
                admissionLate=m.admissionLate;admissionRevoked=m.admissionRevoked
                deliveryLate=m.deliveryLate;deliveryRevoked=m.deliveryRevoked
                pending=m.pending;admissionAgeSamples=m.admissionAgeSamples
                deliveryAttemptAgeSamples=m.deliveryAttemptAgeSamples
                maximumDeliveryAttemptAgeNS=m.deliveryAttemptAgeSamples>0 ? m.maximumDeliveryAttemptAgeNS:nil
            }
        }
        // Schema 3 persists every delivered frame's recognition disposition.
        // The historic schemas omit this rather than invent unknown counts.
        struct Recognition:Codable {
            let calibration:UInt64
            let miss:UInt64
            let verified:UInt64
            let late:UInt64
            let noncurrent:UInt64
            let rejectedClosed:UInt64
            let invalidAge:UInt64
            let revoked:UInt64
            let inFlight:UInt64
            init(_ r:RDCFixtureRecognitionReport) {
                calibration=r.calibration;miss=r.miss;verified=r.verified
                late=r.late;noncurrent=r.noncurrent;rejectedClosed=r.rejectedClosed
                invalidAge=r.invalidAge;revoked=r.revoked;inFlight=r.inFlight
            }
            func reconciles(delivered:UInt64,sampled:UInt64)->Bool {
                var remaining=sampled
                for count in [calibration,miss,verified,late,noncurrent,rejectedClosed] {
                    guard count<=remaining else{return false}
                    remaining-=count
                }
                guard remaining==0,sampled<=delivered,inFlight==0 else{return false}
                var unsampled=delivered-sampled
                for count in [invalidAge,revoked,inFlight] {
                    guard count<=unsampled else{return false}
                    unsampled-=count
                }
                return unsampled==0
            }
        }
        let recognition:Recognition?
        let disposition:Disposition?
        let complete:UInt64
        let ignored:UInt64
        let accepted:UInt64
        let delivered:UInt64
        let superseded:UInt64
        let late:UInt64
        let dropped:UInt64
        let calibrationMatches:UInt64
        let recognitionMisses:UInt64
        let recognitionSamples:UInt64
        let recognitionOver85MS:UInt64
        let maximumAdmissionAgeNS:UInt64?
        let maximumDeliveryAgeNS:UInt64?
        let maximumRecognitionAgeNS:UInt64?
        init(_ m:RDCFixtureStreamMetrics,calibrationMatches:UInt64,
             recognitionMisses:UInt64,recognitionSamples:UInt64,
             recognitionOver85MS:UInt64,maximumRecognitionAgeNS:UInt64?,
             recognition:RDCFixtureRecognitionReport?=nil) {
            self.recognition=recognition.map(Recognition.init)
            disposition=Disposition(m)
            complete=m.complete;ignored=m.ignored;accepted=m.accepted
            delivered=m.delivered;superseded=m.superseded;late=m.late;dropped=m.dropped
            self.calibrationMatches=calibrationMatches
            self.recognitionMisses=recognitionMisses
            self.recognitionSamples=recognitionSamples
            self.recognitionOver85MS=recognitionOver85MS
            maximumAdmissionAgeNS=m.admissionAgeSamples>0 ? m.maximumAdmissionAgeNS:nil
            maximumDeliveryAgeNS=m.delivered>0 ? m.maximumDeliveryAgeNS:nil
            self.maximumRecognitionAgeNS=maximumRecognitionAgeNS
        }
        var valid:Bool {
            // Historic receipts did not contain complete disposition data.
            // Preserve their recovery without retroactively inventing counts.
            guard delivered<=accepted,accepted<=complete,
                  superseded<=accepted-delivered,dropped<=complete-accepted,
                  recognitionSamples<=delivered,calibrationMatches<=recognitionSamples,
                  recognitionMisses<=recognitionSamples-calibrationMatches,
                  recognitionOver85MS<=recognitionSamples,
                  (recognitionSamples>0)==(maximumRecognitionAgeNS != nil) else{return false}
            if let r=recognition {
                guard r.calibration==calibrationMatches,r.miss==recognitionMisses,
                      r.reconciles(delivered:delivered,sampled:recognitionSamples) else{return false}
            }
            if let d=disposition {
                func reconciles(_ total:UInt64,_ parts:[UInt64])->Bool {
                    var rest=total
                    for part in parts {
                        guard part<=rest else{return false}
                        rest-=part
                    }
                    return rest==0
                }
                guard reconciles(complete,[accepted,dropped,d.admissionLate,d.admissionRevoked]),
                      reconciles(accepted,[delivered,superseded,d.deliveryLate,d.deliveryRevoked,d.pending]),
                      reconciles(late,[d.admissionLate,d.deliveryLate]),
                      d.pending<=1,
                      d.admissionAgeSamples<=complete,
                      d.admissionAgeSamples>=complete-d.admissionRevoked,
                      reconciles(d.deliveryAttemptAgeSamples,[delivered,d.deliveryLate]),
                      (d.admissionAgeSamples>0)==(maximumAdmissionAgeNS != nil),
                      (delivered>0)==(maximumDeliveryAgeNS != nil),
                      (d.deliveryAttemptAgeSamples>0)==(d.maximumDeliveryAttemptAgeNS != nil)
                else{return false}
                if let age=maximumAdmissionAgeNS {
                    guard (age>50_000_000)==(d.admissionLate>0) else{return false}
                }
                if let age=d.maximumDeliveryAttemptAgeNS {
                    guard (age>50_000_000)==(d.deliveryLate>0) else{return false}
                }
                if let age=maximumDeliveryAgeNS {
                    guard age<=50_000_000,age<=(d.maximumDeliveryAttemptAgeNS ?? 0) else{return false}
                }
            }
            if let age=maximumRecognitionAgeNS {
                guard (age>85_000_000)==(recognitionOver85MS>0) else{return false}
            }
            return true
        }
    }
    struct Contacts:Codable {
        struct Lane:Codable {
            let began:Int
            let moves:Int
            let completed:Int
            let cancelled:Int
            let targetEntries:Int
            let active:Int
            init(_ stats:RDCFixtureContactTracker.LaneStats) {
                began=stats.began;moves=stats.moves;completed=stats.completed
                cancelled=stats.cancelled;targetEntries=stats.targetEntries;active=stats.active
            }
            var valid:Bool {
                guard [began,moves,completed,cancelled,targetEntries,active].allSatisfy({$0>=0}),
                      active<=10,completed<=began,cancelled<=began-completed,
                      active==began-completed-cancelled,
                      moves==0 || began>0 else{return false}
                return targetEntries<=began || targetEntries-began<=moves
            }
        }
        // The view also accepts touches before capture. Preserve this scope
        // explicitly; a local receipt never claims an external input path.
        private(set) var scope="fixture_view_lifetime_at_last_contact_callback"
        let left:Lane
        let right:Lane
        let active:Int
        let peak:Int
        let overlapNS:UInt64
        let rejectedBatches:Int
        init(_ s:RDCFixtureContactTracker.Snapshot,rejectedBatches:Int) {
            left=Lane(s.left);right=Lane(s.right)
            active=s.contacts.count;peak=s.peakContacts;overlapNS=s.overlapNS
            self.rejectedBatches=rejectedBatches
        }
        var valid:Bool {
            // Peak is a post-batch maximum, not the sum of all contacts.
            // Bound by lifetime begins without adding untrusted Int counters.
            // Opposite-lane history alone does not establish overlap or motion.
            guard scope=="fixture_view_lifetime_at_last_contact_callback",
                  left.valid,right.valid,active==left.active+right.active,
                  active>=0,active<=peak,peak<=10,rejectedBatches>=0,
                  (peak==0)==(left.began==0 && right.began==0),
                  left.began>=peak || right.began>=peak-left.began else{return false}
            return overlapNS==0 || (peak>=2 && left.began>0 && right.began>0)
        }
    }
    private(set) var schema=2
    private(set) var scope="standalone_own_app_diagnostic"
    private(set) var receiptKind="local_fixture_aggregate"
    private(set) var physicalFullCycleQualified=false
    let appVersion:String
    let buildVersion:String
    let route:RDCFixtureReceiptRoute
    let outcome:RDCFixtureReceiptOutcome
    let captureActivated:Bool
    let visionRevision:Int
    let stream:Stream?
    let contacts:Contacts?
    let feedback:Feedback
    let recordedAtUTC:Date
    private static func validVersion(_ value:String)->Bool {
        value=="host-test" ||
        (value.utf8.count<=17 && value.range(of:"^[0-9]{1,5}(\\.[0-9]{1,5}){0,2}$",
                                           options:.regularExpression) != nil)
    }
    // Each decoded challenge sample contributes at most one observation
    // verdict. LateObserved is a subset of expired, not a second expiry.
    // Older receipts retain their unknown recognition residual.
    private var observationsBackedByRecognition:Bool {
        let counts=[feedback.verified,feedback.lateObserved,feedback.noncurrentObservations]
        guard counts.allSatisfy({$0>=0}) else{return false}
        guard counts.contains(where:{$0>0}) else{return true}
        guard let stream,stream.calibrationMatches<=stream.recognitionSamples,
              stream.recognitionMisses<=stream.recognitionSamples-stream.calibrationMatches else{return false}
        var remaining=stream.recognitionSamples-stream.calibrationMatches-stream.recognitionMisses
        for count in counts {
            let amount=UInt64(count)
            guard amount<=remaining else{return false}
            remaining-=amount
        }
        return true
    }
    private var exactRecognitionFeedback:Bool {
        guard let r=stream?.recognition else{return true}
        return UInt64(exactly:feedback.verified)==r.verified &&
            UInt64(exactly:feedback.lateObserved)==r.late &&
            UInt64(exactly:feedback.noncurrentObservations)==r.noncurrent
    }
    var valid:Bool {
        (schema==1 || schema==2 || schema==3) && scope=="standalone_own_app_diagnostic" &&
        (stream.map{schema==1 ? $0.disposition==nil : $0.disposition != nil} ?? true) &&
        (stream.map{schema==3 ? $0.recognition != nil : $0.recognition==nil} ?? true) &&
        observationsBackedByRecognition && exactRecognitionFeedback &&
        receiptKind=="local_fixture_aggregate" && !physicalFullCycleQualified &&
        Self.validVersion(appVersion) && Self.validVersion(buildVersion) &&
        (1...1000).contains(visionRevision) && feedback.valid &&
        (stream?.valid ?? true) && (stream?.disposition?.pending ?? 0)==0 &&
        (contacts?.valid ?? true) &&
        (captureActivated || (stream==nil && feedback.issued==0))
    }
}

// One local file per diagnostic instance; a pending stop is updated only
// by the original terminal outcome. No auto-upload, network, or background
// writer. A failed atomic write leaves the last persisted state intact.
final class RDCFixtureReceiptStore {
    enum Failure:Error {case inconsistentFeedback,invalidTransition,invalidReceipt}
    private static let maximumReceiptBytes=65_536
    private static func encoder()->JSONEncoder {
        let result=JSONEncoder()
        result.dateEncodingStrategy = .iso8601
        result.outputFormatting=[.prettyPrinted,.sortedKeys]
        return result
    }

    // Open only regular files without following symlinks. Bound the read,
    // then require the original bytes to equal the canonical typed encoding.
    // That rejects extra fields, duplicate keys, malformed values and hidden
    // text that a permissive JSON decoder might otherwise ignore.
    private static func isValidReceipt(_ url:URL)->Bool {
        let fd=url.withUnsafeFileSystemRepresentation { path -> Int32 in
            guard let path else{return -1}
            return Darwin.open(path,O_RDONLY|O_NOFOLLOW|O_NONBLOCK|O_CLOEXEC)
        }
        guard fd>=0 else{return false}
        let handle=FileHandle(fileDescriptor:fd,closeOnDealloc:true)
        defer{try? handle.close()}
        var info=stat()
        guard Darwin.fstat(fd,&info)==0,
              (info.st_mode & S_IFMT)==S_IFREG,
              info.st_size>0,info.st_size<=Int64(maximumReceiptBytes),
              let bytes=try? handle.read(upToCount:maximumReceiptBytes+1),
              bytes.count==Int(info.st_size) else{return false}
        let decoder=JSONDecoder()
        decoder.dateDecodingStrategy = .iso8601
        guard let value=try? decoder.decode(RDCFixtureNumericReceipt.self,from:bytes),
              value.valid,let canonical=try? encoder().encode(value) else{return false}
        return bytes==canonical
    }
    private let directory:URL
    private let id=UUID()
    private let lock=NSLock()
    private var savedOutcome:RDCFixtureReceiptOutcome?
    private var savedRoute:RDCFixtureReceiptRoute?
    private var savedActivation:Bool?
    private var savedRevision:Int?
    private var savedSchema:Int?

    init(directory:URL?=nil) {
        self.directory=directory ?? FileManager.default.urls(for:.applicationSupportDirectory,in:.userDomainMask)[0]
            .appendingPathComponent("RDCFixtureReceipts",isDirectory:true)
    }

    // Read only this app's own locally persisted numeric receipts.
    // This is an owner-visible recovery option, not automatic export.
    func latestSavedReceipt()->URL? {
        lock.lock();defer{lock.unlock()}
        let keys:Set<URLResourceKey>=[.isRegularFileKey,.isSymbolicLinkKey,.contentModificationDateKey]
        let files=(try? FileManager.default.contentsOfDirectory(at:directory,
            includingPropertiesForKeys:Array(keys),options:[.skipsHiddenFiles])) ?? []
        return files.compactMap { url -> (URL,Date)? in
            let stem=url.deletingPathExtension().lastPathComponent
            guard url.pathExtension=="json",stem.hasPrefix("fixture-"),
                let id=UUID(uuidString:String(stem.dropFirst("fixture-".count))),
                stem=="fixture-"+id.uuidString,
                let r=try? url.resourceValues(forKeys:keys),r.isRegularFile==true,
                r.isSymbolicLink != true,let date=r.contentModificationDate else {return nil}
            return (url,date)
        }.sorted { a,b in
            a.1==b.1 ? a.0.lastPathComponent>b.0.lastPathComponent : a.1>b.1
        }.first { Self.isValidReceipt($0.0) }?.0
    }

    func save(route:RDCFixtureReceiptRoute,outcome:RDCFixtureReceiptOutcome,
              captureActivated:Bool,visionRevision:Int,
              stream:RDCFixtureNumericReceipt.Stream?,contacts:RDCFixtureNumericReceipt.Contacts?,
              feedback:RDCFixtureNumericReceipt.Feedback)throws->URL {
        lock.lock();defer{lock.unlock()}
        let url=directory.appendingPathComponent("fixture-"+id.uuidString+".json")
        let schema=stream?.recognition != nil ? 3 : 2
        if let old=savedOutcome {
            if old != .stopPending || outcome == .stopPending {return url}
            guard savedRoute==route,savedActivation==captureActivated,savedRevision==visionRevision,savedSchema==schema
            else {throw Failure.invalidTransition}
        }
        guard feedback.valid else {throw Failure.inconsistentFeedback}
        let bundle=Bundle.main
        let value=RDCFixtureNumericReceipt(
            schema:schema,
            appVersion:bundle.object(forInfoDictionaryKey:"CFBundleShortVersionString") as? String ?? "host-test",
            buildVersion:bundle.object(forInfoDictionaryKey:"CFBundleVersion") as? String ?? "host-test",
            route:route,outcome:outcome,captureActivated:captureActivated,
            visionRevision:visionRevision,stream:stream,contacts:contacts,feedback:feedback,
            recordedAtUTC:Date())
        guard value.valid else {throw Failure.invalidReceipt}
        let bytes=try Self.encoder().encode(value)
        guard bytes.count<=Self.maximumReceiptBytes else{throw Failure.invalidReceipt}
        try FileManager.default.createDirectory(at:directory,withIntermediateDirectories:true)
        #if os(iOS)
        try bytes.write(to:url,options:[.atomic,.completeFileProtectionUntilFirstUserAuthentication])
        #else
        try bytes.write(to:url,options:.atomic)
        #endif
        savedOutcome=outcome;savedRoute=route;savedActivation=captureActivated;savedRevision=visionRevision;savedSchema=schema
        return url
    }
}
