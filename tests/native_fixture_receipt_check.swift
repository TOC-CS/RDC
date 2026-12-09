import Foundation
import CoreMedia
import CoreVideo

@main struct ReceiptCheck {
    static func main() throws {
        var checks=0
        func check(_ condition:@autoclosure ()->Bool,_ description:String) {
            checks+=1
            guard condition() else {print("FAIL \(description)");exit(1)}
        }
        let root=FileManager.default.temporaryDirectory.appendingPathComponent("rdc-receipt-test-"+UUID().uuidString,isDirectory:true)
        defer {try? FileManager.default.removeItem(at:root)}
        let store=RDCFixtureReceiptStore(directory:root)
        let ledger=RDCFixtureFeedbackLedger()
        check(ledger.activate(),"activate synthetic ledger")
        let t=ledger.issue(at:100)!
        check(ledger.markRendered(t),"mark generated image")
        check(ledger.observe(t,at:50_000_100),"verified local challenge")
        let t2=ledger.issue(at:100_000_100)!
        check(ledger.markRendered(t2),"second image")
        ledger.close(at:100_000_101)
        let fb=RDCFixtureNumericReceipt.Feedback(ledger.report(at:100_000_102))
        check(fb.issued==2 && fb.verified==1 && fb.aborted==1 && fb.pending==0,"reconciled optical counters")
        check(fb.maximumVerifiedNS==50_000_000,"exact integer nanoseconds")
        let noSamples=RDCFixtureNumericReceipt.Feedback(RDCFixtureFeedbackLedger().report(at:0))
        check(noSamples.maximumVerifiedNS==nil,"no verified sample is absent, not zero")

        var pixels:CVPixelBuffer?
        precondition(CVPixelBufferCreate(kCFAllocatorDefault,64,48,kCVPixelFormatType_32BGRA,nil,&pixels)==kCVReturnSuccess)
        var format:CMVideoFormatDescription?
        precondition(CMVideoFormatDescriptionCreateForImageBuffer(allocator:kCFAllocatorDefault,imageBuffer:pixels!,formatDescriptionOut:&format)==noErr)
        var timing=CMSampleTimingInfo(duration:CMTime(value:1,timescale:60),presentationTimeStamp:CMTime(value:1,timescale:60),decodeTimeStamp:.invalid)
        var sample:CMSampleBuffer?
        precondition(CMSampleBufferCreateReadyWithImageBuffer(allocator:kCFAllocatorDefault,imageBuffer:pixels!,formatDescription:format!,sampleTiming:&timing,sampleBufferOut:&sample)==noErr)
        var now:UInt64=1_000_000_000
        let measured=RDCFixtureFrameGate(timeSource:.callbackReceipt,clock:{now},ticksToNanoseconds:{Double($0)})
        let measuredEpoch=measured.begin()
        check(measured.offer(measuredEpoch,sample:sample!,status:.complete,displayTicks:nil,callbackTicks:now-1_000_000,orientation:1) == .accepted,"receipt fixture admitted")
        check(measured.take(measuredEpoch) != nil,"receipt fixture delivered")
        measured.invalidate(measuredEpoch)
        let measuredStream=RDCFixtureNumericReceipt.Stream(measured.metrics(measuredEpoch)!,calibrationMatches:0,
            recognitionMisses:0,recognitionSamples:1,recognitionOver85MS:0,maximumRecognitionAgeNS:2_000_000)
        check(measuredStream.valid,"reconciled numeric stream")

        func save(_ outcome:RDCFixtureReceiptOutcome, activated:Bool=true) throws -> URL {
            try store.save(route:.replayKitCallbackEntry,outcome:outcome,
                           captureActivated:activated,visionRevision:1,
                           stream:measuredStream,contacts:nil,feedback:fb)
        }
        let pending=try save(.stopPending)
        check(FileManager.default.fileExists(atPath:pending.path),"revocation receipt exists")
        let before=try Data(contentsOf:pending)
        let duplicate=try save(.stopPending)
        check(duplicate==pending,"duplicate pending returns original path")
        check(try! Data(contentsOf:pending)==before,"duplicate pending does not rewrite")
        let done=try save(.finished)
        check(done==pending,"terminal status uses same run receipt")
        let bytes=try Data(contentsOf:done)
        check(bytes != before,"terminal state persisted")
        let j=try JSONSerialization.jsonObject(with:bytes) as! [String:Any]
        check(j["schema"] as? Int==2,"schema")
        check(j["scope"] as? String=="standalone_own_app_diagnostic","scope")
        check(j["route"] as? String=="replaykit_callback_entry","clock provenance")
        check(j["outcome"] as? String=="finished","terminal state")
        check(j["captureActivated"] as? Bool==true,"capture activation distinguished")
        check(j["physicalFullCycleQualified"] as? Bool==false,"cannot claim full physical qualification")
        check(j["receiptKind"] as? String=="local_fixture_aggregate","local receipt kind")
        check(j["buildVersion"] is String && j["appVersion"] is String,"build version present")
        let optical=j["feedback"] as! [String:Any]
        check(optical["verified"] as? Int==1 && optical["aborted"] as? Int==1,"numeric counters serialized")
        check(optical["maximumVerifiedNS"] as? UInt64==50_000_000,"numeric maximum")
        let serialized=String(decoding:bytes,as:UTF8.self)
        check(!serialized.contains(t.nonce.uuidString) && !serialized.contains(t.payload),"no marker nonce or payload")
        let repeated=try save(.failed)
        check(repeated==done,"terminal state immutable")
        check(try! Data(contentsOf:done)==bytes,"late terminal callback cannot rewrite")

        let separate=RDCFixtureReceiptStore(directory:root)
        let refused=try separate.save(route:.screenCaptureKitDisplay,outcome:.failed,
                            captureActivated:false,visionRevision:4,
                            stream:nil,contacts:nil,feedback:noSamples)
        check(refused != done,"distinct runs never overwrite")
        let rejected=try JSONSerialization.jsonObject(with:Data(contentsOf:refused)) as! [String:Any]
        check(rejected["captureActivated"] as? Bool==false && rejected["outcome"] as? String=="failed","start refusal recorded")
        check((rejected["feedback"] as? [String:Any])?["maximumVerifiedNS"]==nil,"absent maximum serialized without fabricated zero")
        check(try! FileManager.default.contentsOfDirectory(atPath:root.path).count==2,"one file per run")
        var tracker=RDCFixtureContactTracker()
        let left=RDCFixturePoint(x:0.25,y:0.5)
        let right=RDCFixturePoint(x:0.75,y:0.5)
        check(tracker.apply([
            .init(id:1,phase:.began,point:left),
            .init(id:2,phase:.began,point:right)
        ],at:100,targets:nil),"two independent synthetic contacts")
        check(tracker.apply([
            .init(id:1,phase:.ended,point:left),
            .init(id:2,phase:.ended,point:right)
        ],at:400,targets:nil),"release both contacts")
        let contacts=RDCFixtureNumericReceipt.Contacts(tracker.snapshot(at:400),rejectedBatches:0)
        check(contacts.active==0 && contacts.peak==2 && contacts.overlapNS==300,"aggregate overlap and release")
        check(contacts.left.completed==1 && contacts.right.completed==1,"both lane releases counted")
        let gate=RDCFixtureFrameGate(timeSource:.callbackReceipt)
        let epoch=gate.begin()
        let empty=RDCFixtureNumericReceipt.Stream(gate.metrics(epoch)!,calibrationMatches:0,
            recognitionMisses:0,recognitionSamples:0,recognitionOver85MS:0,maximumRecognitionAgeNS:nil)
        check(empty.maximumAdmissionAgeNS==nil && empty.maximumDeliveryAgeNS==nil &&
              empty.maximumRecognitionAgeNS==nil,"absent stream timings stay absent")
        let staleEpoch=measured.begin()
        check(measured.offer(staleEpoch,sample:sample!,status:.complete,displayTicks:nil,callbackTicks:now-40_000_000,orientation:1) == .accepted,"late-only fixture initially accepted")
        now += 20_000_000
        check(measured.take(staleEpoch)==nil,"late-only fixture dropped on take")
        measured.invalidate(staleEpoch)
        let lateOnly=RDCFixtureNumericReceipt.Stream(measured.metrics(staleEpoch)!,calibrationMatches:0,
            recognitionMisses:0,recognitionSamples:0,recognitionOver85MS:0,maximumRecognitionAgeNS:nil)
        check(lateOnly.valid && lateOnly.maximumDeliveryAgeNS==nil && lateOnly.disposition?.maximumDeliveryAttemptAgeNS==60_000_000,"late-only maximum preserved separately")
        let lateStore=RDCFixtureReceiptStore(directory:root.appendingPathComponent("late-only",isDirectory:true))
        let latePath=try lateStore.save(route:.replayKitCallbackEntry,outcome:.finished,captureActivated:true,visionRevision:1,stream:lateOnly,contacts:nil,feedback:noSamples)
        check(lateStore.latestSavedReceipt()?.standardizedFileURL.path==latePath.standardizedFileURL.path,"late-only receipt recovers canonically")
        let third=RDCFixtureReceiptStore(directory:root)
        let aggregate=try third.save(route:.replayKitCallbackEntry,outcome:.stopPending,
            captureActivated:true,visionRevision:1,stream:measuredStream,contacts:contacts,feedback:fb)
        do {
            _=try third.save(route:.screenCaptureKitDisplay,outcome:.finished,
                captureActivated:true,visionRevision:1,stream:measuredStream,contacts:contacts,feedback:fb)
            check(false,"incompatible route transition refused")
        } catch {check(true,"incompatible route transition refused")}
        let same=try third.save(route:.replayKitCallbackEntry,outcome:.finished,
            captureActivated:true,visionRevision:1,stream:measuredStream,contacts:contacts,feedback:fb)
        check(same==aggregate,"same file through stop completion")
        let aggregateJSON=try JSONSerialization.jsonObject(with:Data(contentsOf:same)) as! [String:Any]
        let touch=aggregateJSON["contacts"] as! [String:Any]
        check(touch["active"] as? Int==0 && touch["peak"] as? Int==2,"saved independent contacts")
        check(touch["scope"] as? String=="fixture_view_lifetime_at_last_contact_callback","contact scope explicit")
        let serializedTouch=String(decoding:try JSONSerialization.data(withJSONObject:touch),as:UTF8.self)
        check(!serializedTouch.contains("\"point\"") && !serializedTouch.contains("\"id\""),"no coordinates or touch identities")
        try FileManager.default.setAttributes([.modificationDate:Date(timeIntervalSince1970:10)],ofItemAtPath:done.path)
        try FileManager.default.setAttributes([.modificationDate:Date(timeIntervalSince1970:20)],ofItemAtPath:refused.path)
        try FileManager.default.setAttributes([.modificationDate:Date(timeIntervalSince1970:30)],ofItemAtPath:same.path)
        try Data("not a receipt".utf8).write(to:root.appendingPathComponent("unrelated.json"))
        try FileManager.default.createSymbolicLink(at:root.appendingPathComponent("fixture-link.json"),withDestinationURL:root.appendingPathComponent("unrelated.json"))
        let recovered=RDCFixtureReceiptStore(directory:root).latestSavedReceipt()
        check(recovered?.standardizedFileURL.path==same.standardizedFileURL.path,
              "recovery selects the same file across equivalent platform paths")
        let malformed=root.appendingPathComponent("fixture-not-a-uuid.json")
        try Data("not a generated receipt".utf8).write(to:malformed)
        try FileManager.default.setAttributes([.modificationDate:Date(timeIntervalSince1970:40)],ofItemAtPath:malformed.path)
        check(RDCFixtureReceiptStore(directory:root).latestSavedReceipt()?.standardizedFileURL.path==same.standardizedFileURL.path,
              "recovery excludes files that do not have generated receipt names")
        let live=RDCFixtureFeedbackLedger()
        check(live.activate(),"live challenge test starts")
        check(live.issue(at:100) != nil,"pending challenge exists")
        let pendingFeedback=RDCFixtureNumericReceipt.Feedback(live.report(at:101))
        do {
            _=try RDCFixtureReceiptStore(directory:root).save(route:.replayKitCallbackEntry,outcome:.finished,
                captureActivated:true,visionRevision:1,stream:nil,contacts:nil,feedback:pendingFeedback)
            check(false,"unresolved challenge cannot enter terminal receipt")
        } catch {check(true,"unresolved challenge refused")}
        // QA-001: valid generated filenames alone are insufficient.
        let qaRoot=root.appendingPathComponent("qa-recovery",isDirectory:true)
        let qa=RDCFixtureReceiptStore(directory:qaRoot)
        let valid=try qa.save(route:.replayKitCallbackEntry,outcome:.finished,
            captureActivated:true,visionRevision:1,stream:measuredStream,contacts:contacts,feedback:fb)
        let validBytes=try Data(contentsOf:valid)
        let validText=String(decoding:validBytes,as:UTF8.self)
        try FileManager.default.setAttributes([.modificationDate:Date(timeIntervalSince1970:10)],ofItemAtPath:valid.path)
        func fixtureFile(_ bytes:Data)throws->URL {
            let u=qaRoot.appendingPathComponent("fixture-"+UUID().uuidString+".json")
            try bytes.write(to:u)
            try FileManager.default.setAttributes([.modificationDate:Date(timeIntervalSince1970:100)],ofItemAtPath:u.path)
            return u
        }
        func checkRejected(_ bytes:Data,_ label:String)throws {
            let u=try fixtureFile(bytes)
            defer {try? FileManager.default.removeItem(at:u)}
            check(qa.latestSavedReceipt()?.standardizedFileURL.path==valid.standardizedFileURL.path,label)
            check(try! Data(contentsOf:valid)==validBytes,"valid original remains intact")
        }
        func changed(_ old:String,_ new:String)->Data {
            precondition(validText.contains(old),"test replacement not found")
            return Data(validText.replacingOccurrences(of:old,with:new).utf8)
        }
        try checkRejected(Data("malformed JSON".utf8),"malformed generated filename rejected")
        try checkRejected(Data("{}".utf8),"empty schema rejected")
        try checkRejected(Data(repeating:65,count:65_537),"oversized receipt rejected")
        try checkRejected(changed("\"schema\" : 2","\"schema\" : 999"),"unsupported schema rejected")
        try checkRejected(changed("\"physicalFullCycleQualified\" : false","\"physicalFullCycleQualified\" : true"),"false physical qualification rejected")
        try checkRejected(changed("\"issued\" : 2","\"issued\" : 1"),"inconsistent challenge totals rejected")
        try checkRejected(changed("\"issued\" : 2","\"issued\" : -2"),"negative counters rejected")
        try checkRejected(changed("\"maximumVerifiedNS\" : 50000000","\"maximumVerifiedNS\" : 300000001"),"over-budget challenge maximum rejected")
        try checkRejected(changed("\"verified\" : 1","\"verified\" : 9223372036854775807"),"overflowing counter combination rejected without crash")
        try checkRejected(changed("\"peak\" : 2","\"peak\" : 99"),"invalid physical contact count rejected")
        try checkRejected(changed("\"recognitionSamples\" : 1","\"recognitionSamples\" : 2"),"recognition without frame delivery rejected")
        try checkRejected(changed("\"captureActivated\" : true","\"captureActivated\" : false"),"unactivated capture cannot report results")
        try checkRejected(changed("\"receiptKind\" : \"local_fixture_aggregate\"","\"receiptKind\" : \"arbitrary_payload\""),"unrecognized receipt kind rejected")
        try checkRejected(changed("\"appVersion\" : \"host-test\"","\"appVersion\" : \"unapproved_private_text\""),"arbitrary version text rejected")
        try checkRejected(changed("\"schema\" : 2","\"extra\" : \"unapproved_private_text\",\n  \"schema\" : 2"),"unknown data field rejected")
        try checkRejected(changed("\"schema\" : 2","\"schema\" : 1,\n  \"schema\" : 2"),"duplicate JSON keys rejected")
        try checkRejected(changed("\"pending\" : 0,","\"pending\" : 1,"),"pending terminal frame rejected")
        try checkRejected(changed("\"deliveryRevoked\" : 0","\"deliveryRevoked\" : 1"),"invented terminal disposition rejected")
        try checkRejected(changed("\"admissionAgeSamples\" : 1","\"admissionAgeSamples\" : 0"),"missing admission sample count rejected")
        try checkRejected(changed("\"maximumDeliveryAttemptAgeNS\" : 1000000","\"maximumDeliveryAttemptAgeNS\" : 60000000"),"inconsistent attempted age rejected")
        func validateMutation(_ change:(inout [String:Any])->Void)throws->Bool {
            var object=try JSONSerialization.jsonObject(with:validBytes) as! [String:Any]
            change(&object)
            let decoder=JSONDecoder()
            decoder.dateDecodingStrategy = .iso8601
            let data=try JSONSerialization.data(withJSONObject:object)
            return try decoder.decode(RDCFixtureNumericReceipt.self,from:data).valid
        }
        let missingDisposition=try validateMutation { object in
            var stream=object["stream"] as! [String:Any]
            stream.removeValue(forKey:"disposition")
            object["stream"]=stream
        }
        check(!missingDisposition,"new schema requires explicit frame disposition")
        let falseFeedback=try validateMutation { object in
            var stream=object["stream"] as! [String:Any]
            stream["recognitionSamples"]=0
            stream.removeValue(forKey:"maximumRecognitionAgeNS")
            object["stream"]=stream
        }
        check(!falseFeedback,"verified feedback cannot exceed recognized samples")
        // QA-005: a verified optical challenge must be backed by a
        // decoded challenge sample, not a calibration or a recognition miss.
        let noStream=try validateMutation { $0.removeValue(forKey:"stream") }
        check(!noStream,"verified challenge requires stream")
        let calibrationOnly=try validateMutation { object in
            var stream=object["stream"] as! [String:Any]
            stream["calibrationMatches"]=1
            object["stream"]=stream
        }
        check(!calibrationOnly,"calibration cannot back verified challenge")
        let missOnly=try validateMutation { object in
            var stream=object["stream"] as! [String:Any]
            stream["recognitionMisses"]=1
            object["stream"]=stream
        }
        check(!missOnly,"recognition miss cannot back verified challenge")
        let invalidStore=RDCFixtureReceiptStore(directory:root.appendingPathComponent("qa005-invalid"))
        do {
            _=try invalidStore.save(route:.replayKitCallbackEntry,outcome:.finished,
                captureActivated:true,visionRevision:1,stream:nil,contacts:nil,feedback:fb)
            check(false,"impossible verified receipt rejected at save")
        } catch {check(true,"impossible verified receipt rejected at save")}
        check(invalidStore.latestSavedReceipt()==nil,"invalid save creates no recoverable file")
        func canonicalMutation(_ change:(inout [String:Any])->Void)throws->Data {
            var object=try JSONSerialization.jsonObject(with:validBytes) as! [String:Any]
            change(&object)
            let decoder=JSONDecoder()
            decoder.dateDecodingStrategy = .iso8601
            let receipt=try decoder.decode(RDCFixtureNumericReceipt.self,
                from:JSONSerialization.data(withJSONObject:object))
            let encoder=JSONEncoder()
            encoder.dateEncodingStrategy = .iso8601
            encoder.outputFormatting=[.prettyPrinted,.sortedKeys]
            return try encoder.encode(receipt)
        }
        try checkRejected(canonicalMutation{$0.removeValue(forKey:"stream")},"canonical missing stream rejected")
        try checkRejected(canonicalMutation{ object in
            var stream=object["stream"] as! [String:Any]
            stream["calibrationMatches"]=1
            object["stream"]=stream
        },"canonical calibration-only challenge rejected")
        try checkRejected(canonicalMutation{ object in
            var stream=object["stream"] as! [String:Any]
            stream["recognitionMisses"]=1
            object["stream"]=stream
        },"canonical miss-only challenge rejected")
        // QA-006: decoded samples have mutually exclusive observation outcomes.
        for schema in [1,2] {
            for route in ["replaykit_callback_entry","screen_capture_kit_display"] {
                func observationMutation(_ change:(inout [String:Any])->Void)throws->Data {
                    try canonicalMutation { object in
                        object["schema"]=schema;object["route"]=route
                        if schema==1 {
                            var stream=object["stream"] as! [String:Any]
                            stream.removeValue(forKey:"disposition");object["stream"]=stream
                        }
                        change(&object)
                    }
                }
                try checkRejected(observationMutation { object in
                    var f=object["feedback"] as! [String:Any]
                    f["noncurrentObservations"]=1
                    object["feedback"]=f
                },"QA006 verified plus noncurrent exceeds decoded sample")
                try checkRejected(observationMutation { object in
                    var f=object["feedback"] as! [String:Any]
                    f["aborted"]=0;f["expired"]=1;f["lateObserved"]=1
                    object["feedback"]=f
                },"QA006 verified plus late exceeds decoded sample")
                try checkRejected(observationMutation { object in
                    var f=object["feedback"] as! [String:Any]
                    f["noncurrentObservations"]=Int.max
                    object["feedback"]=f
                },"QA006 large noncurrent count rejected without overflow")
                try checkRejected(observationMutation { object in
                    object.removeValue(forKey:"stream")
                    var f=object["feedback"] as! [String:Any]
                    f["verified"]=0;f["aborted"]=1;f["expired"]=1;f["lateObserved"]=1
                    f.removeValue(forKey:"maximumVerifiedNS")
                    object["feedback"]=f
                },"QA006 late observation needs stream")
                try checkRejected(observationMutation { object in
                    object.removeValue(forKey:"stream")
                    var f=object["feedback"] as! [String:Any]
                    f["verified"]=0;f["aborted"]=2;f["noncurrentObservations"]=1
                    f.removeValue(forKey:"maximumVerifiedNS")
                    object["feedback"]=f
                },"QA006 noncurrent observation needs stream")
                let mixed=try observationMutation { object in
                    var f=object["feedback"] as! [String:Any]
                    f["aborted"]=0;f["expired"]=1;f["lateObserved"]=1;f["noncurrentObservations"]=1
                    object["feedback"]=f
                    var stream=object["stream"] as! [String:Any]
                    for key in ["complete","accepted","delivered","recognitionSamples"] {stream[key]=3}
                    if schema==2 {
                        var d=stream["disposition"] as! [String:Any]
                        d["admissionAgeSamples"]=3;d["deliveryAttemptAgeSamples"]=3
                        stream["disposition"]=d
                    }
                    object["stream"]=stream
                }
                let mixedURL=try fixtureFile(mixed)
                check(qa.latestSavedReceipt()?.standardizedFileURL.path==mixedURL.standardizedFileURL.path,
                      "QA006 mixed verified late noncurrent exactly reconciles")
                try FileManager.default.removeItem(at:mixedURL)
                let genuine=try observationMutation { object in
                    var f=object["feedback"] as! [String:Any]
                    f["verified"]=0;f["aborted"]=1;f["expired"]=1;f["lateObserved"]=1
                    f.removeValue(forKey:"maximumVerifiedNS")
                    object["feedback"]=f
                }
                let genuineURL=try fixtureFile(genuine)
                check(qa.latestSavedReceipt()?.standardizedFileURL.path==genuineURL.standardizedFileURL.path,
                      "QA006 late alone is valid and not counted twice")
                try FileManager.default.removeItem(at:genuineURL)
                let noncurrent=try observationMutation { object in
                    var f=object["feedback"] as! [String:Any]
                    f["verified"]=0;f["aborted"]=2;f["noncurrentObservations"]=1
                    f.removeValue(forKey:"maximumVerifiedNS")
                    object["feedback"]=f
                }
                let noncurrentURL=try fixtureFile(noncurrent)
                check(qa.latestSavedReceipt()?.standardizedFileURL.path==noncurrentURL.standardizedFileURL.path,
                      "QA006 noncurrent alone is valid")
                try FileManager.default.removeItem(at:noncurrentURL)
            }
        }
        // QA-007: contact aggregates must have a possible tracker history.
        // The original view-lifetime scope is retained; it is not physical acceptance.
        for schema in [1,2] {
            for route in ["replaykit_callback_entry","screen_capture_kit_display"] {
                func contactMutation(_ change:(inout [String:Any])->Void)throws->Data {
                    try canonicalMutation { object in
                        object["schema"]=schema;object["route"]=route
                        if schema==1 {
                            var stream=object["stream"] as! [String:Any]
                            stream.removeValue(forKey:"disposition");object["stream"]=stream
                        }
                        var c=object["contacts"] as! [String:Any]
                        change(&c);object["contacts"]=c
                    }
                }
                try checkRejected(contactMutation { c in
                    c["peak"]=3
                },"QA007 peak cannot exceed all begins")
                try checkRejected(contactMutation { c in
                    c["peak"]=0;c["overlapNS"]=0
                },"QA007 historical begins require nonzero peak")
                try checkRejected(contactMutation { c in
                    var l=c["left"] as! [String:Any]
                    l["began"]=0;l["completed"]=0;l["moves"]=1
                    c["left"]=l;c["peak"]=1;c["overlapNS"]=0
                },"QA007 movement without begin")
                try checkRejected(contactMutation { c in
                    var l=c["left"] as! [String:Any]
                    l["began"]=2;l["completed"]=2
                    var r=c["right"] as! [String:Any]
                    r["began"]=0;r["completed"]=0
                    c["left"]=l;c["right"]=r
                },"QA007 overlap requires both lanes")
                try checkRejected(contactMutation { c in
                    for key in ["left","right"] {
                        var l=c[key] as! [String:Any]
                        l["began"]=0;l["completed"]=0;c[key]=l
                    }
                    c["peak"]=1;c["overlapNS"]=0
                },"QA007 peak without begins")
                let huge=try contactMutation { c in
                    for key in ["left","right"] {
                        var l=c[key] as! [String:Any]
                        l["began"]=Int.max;l["completed"]=Int.max;c[key]=l
                    }
                }
                let u=try fixtureFile(huge)
                check(qa.latestSavedReceipt()?.standardizedFileURL.path==u.standardizedFileURL.path,
                      "QA007 huge possible history does not overflow")
                try FileManager.default.removeItem(at:u)
                func positive(_ batches:[(UInt64,[RDCFixtureContactEvent])],
                              rejected:Int=0, label:String)throws {
                    var track=RDCFixtureContactTracker()
                    for (ns,events) in batches {
                        check(track.apply(events,at:ns,targets:nil),"QA007 accepted real tracker batch")
                    }
                    let summary=RDCFixtureNumericReceipt.Contacts(track.snapshot(at:batches.last?.0 ?? 0),rejectedBatches:rejected)
                    let raw=try JSONEncoder().encode(summary)
                    let c=try JSONSerialization.jsonObject(with:raw) as! [String:Any]
                    let data=try canonicalMutation { object in
                        object["schema"]=schema;object["route"]=route
                        object["captureActivated"]=false;object["outcome"]="cancelled"
                        object.removeValue(forKey:"stream")
                        object["contacts"]=c
                        var f=object["feedback"] as! [String:Any]
                        f["issued"]=0;f["verified"]=0;f["aborted"]=0
                        f.removeValue(forKey:"maximumVerifiedNS");object["feedback"]=f
                    }
                    let url=try fixtureFile(data)
                    check(qa.latestSavedReceipt()?.standardizedFileURL.path==url.standardizedFileURL.path,label)
                    try FileManager.default.removeItem(at:url)
                }
                func ev(_ id:Int,_ phase:RDCFixtureContactPhase,_ point:RDCFixturePoint)->RDCFixtureContactEvent {
                    .init(id:id,phase:phase,point:point)
                }
                try positive([],label:"QA007 empty history")
                try positive([],rejected:2,label:"QA007 rejected only")
                try positive([(10,[ev(1,.began,left),ev(2,.began,left)]),
                              (20,[ev(1,.ended,left),ev(2,.ended,left)])],label:"QA007 same lane peak2 overlap0")
                try positive([(10,[ev(1,.began,left)]),(20,[ev(1,.ended,left)]),
                              (30,[ev(2,.began,right)]),(40,[ev(2,.ended,right)])],label:"QA007 sequential opposite lanes peak1")
                try positive([(10,[ev(1,.began,left),ev(2,.began,right)]),
                              (10,[ev(1,.ended,left),ev(2,.ended,right)])],label:"QA007 zero duration dual contact")
                try positive([(10,[ev(1,.began,left),ev(2,.began,right)]),
                              (20,[ev(1,.ended,left),ev(2,.ended,right)])],label:"QA007 stationary dual overlap")
                try positive([(10,[ev(1,.began,left)]),(20,[ev(1,.moved,right)])],
                             label:"QA007 crossing center retains lane and active pre-capture")
            }
        }
        // Schema 3 persists exactly the delivered recognition outcomes.
        var accounting=RDCFixtureRecognitionAccounting()
        let recognitionEpoch=UUID()
        let recognitionTicket=accounting.reserve(epoch:recognitionEpoch)!
        check(accounting.finish(ticket:recognitionTicket,outcome:.decoded(.verified)),
              "schema3 sample accounted")
        accounting.revoke()
        let receiptGate=RDCFixtureFrameGate(timeSource:.callbackReceipt,clock:{now},ticksToNanoseconds:{Double($0)})
        let receiptEpoch=receiptGate.begin()
        check(receiptGate.offer(receiptEpoch,sample:sample!,status:.complete,displayTicks:nil,callbackTicks:now-1_000_000,orientation:1) == .accepted,"schema3 frame admitted")
        check(receiptGate.take(receiptEpoch) != nil,"schema3 frame delivered")
        receiptGate.invalidate(receiptEpoch)
        let accountedStream=RDCFixtureNumericReceipt.Stream(receiptGate.metrics(receiptEpoch)!,calibrationMatches:0,
            recognitionMisses:0,recognitionSamples:1,recognitionOver85MS:0,maximumRecognitionAgeNS:2_000_000,
            recognition:accounting.report)
        for route in [RDCFixtureReceiptRoute.replayKitCallbackEntry,.screenCaptureKitDisplay] {
            let folder=root.appendingPathComponent("schema3-"+route.rawValue)
            let schemaStore=RDCFixtureReceiptStore(directory:folder)
            let saved=try schemaStore.save(route:route,outcome:.stopPending,captureActivated:true,visionRevision:1,
                stream:accountedStream,contacts:nil,feedback:fb)
            let data=try Data(contentsOf:saved)
            let obj=try JSONSerialization.jsonObject(with:data) as! [String:Any]
            check(obj["schema"] as? Int==3,"schema3 persisted")
            check(schemaStore.latestSavedReceipt()?.standardizedFileURL.path==saved.standardizedFileURL.path,
                  "schema3 canonical recovery")
            do {
                _=try schemaStore.save(route:route,outcome:.finished,captureActivated:true,visionRevision:1,
                    stream:measuredStream,contacts:nil,feedback:fb)
                check(false,"schema downgrade blocked")
            } catch {check(true,"schema downgrade blocked")}
            check(try! Data(contentsOf:saved)==data,"failed downgrade preserves pending receipt")
            let terminal=try schemaStore.save(route:route,outcome:.finished,captureActivated:true,visionRevision:1,
                stream:accountedStream,contacts:nil,feedback:fb)
            check(terminal==saved,"schema3 terminal same file")
            let original=try Data(contentsOf:terminal)
            func mutate(_ change:(inout [String:Any])->Void)throws->Data {
                var obj=try JSONSerialization.jsonObject(with:original) as! [String:Any]
                change(&obj)
                let decoder=JSONDecoder();decoder.dateDecodingStrategy = .iso8601
                let v=try decoder.decode(RDCFixtureNumericReceipt.self,from:JSONSerialization.data(withJSONObject:obj))
                let encoder=JSONEncoder();encoder.dateEncodingStrategy = .iso8601
                encoder.outputFormatting=[.prettyPrinted,.sortedKeys]
                return try encoder.encode(v)
            }
            func reject(_ label:String,_ change:(inout [String:Any])->Void)throws {
                let invalid=folder.appendingPathComponent("fixture-"+UUID().uuidString+".json")
                try mutate(change).write(to:invalid)
                try FileManager.default.setAttributes([.modificationDate:Date().addingTimeInterval(100)],ofItemAtPath:invalid.path)
                check(schemaStore.latestSavedReceipt()?.standardizedFileURL.path==saved.standardizedFileURL.path,label)
                try FileManager.default.removeItem(at:invalid)
            }
            try reject("schema3 missing recognition rejected") { obj in
                var stream=obj["stream"] as! [String:Any]
                stream.removeValue(forKey:"recognition");obj["stream"]=stream
            }
            try reject("schema2 cannot contain schema3 counters") {$0["schema"]=2}
            for (key,value) in [("inFlight",1),("revoked",1),("invalidAge",1),("calibration",1),("miss",1),("verified",0),("late",1),("noncurrent",1),("rejectedClosed",1)] {
                try reject("schema3 invalid count "+key) { obj in
                    var stream=obj["stream"] as! [String:Any]
                    var rec=stream["recognition"] as! [String:Any]
                    rec[key]=value;stream["recognition"]=rec;obj["stream"]=stream
                }
            }
            try reject("schema3 rejects overflow without summing") { obj in
                var stream=obj["stream"] as! [String:Any]
                var rec=stream["recognition"] as! [String:Any]
                rec["revoked"]=UInt64.max;rec["invalidAge"]=UInt64.max
                stream["recognition"]=rec;obj["stream"]=stream
            }
            try reject("schema3 exact ledger agreement") { obj in
                var f=obj["feedback"] as! [String:Any]
                f["verified"]=0;f["aborted"]=2;f.removeValue(forKey:"maximumVerifiedNS")
                obj["feedback"]=f
            }
            try reject("schema3 recognizes mismatched decoded classification") { obj in
                var stream=obj["stream"] as! [String:Any]
                var rec=stream["recognition"] as! [String:Any]
                rec["verified"]=0;rec["noncurrent"]=1;stream["recognition"]=rec;obj["stream"]=stream
            }
            // Delivered but never sampled must remain recoverable, not vanish.
            for outcome in [RDCFixtureRecognitionOutcome.invalidAge,.miss,.calibration] {
                var tracker=RDCFixtureRecognitionAccounting()
                let ticket=tracker.reserve(epoch:recognitionEpoch)!
                check(tracker.finish(ticket:ticket,outcome:outcome),"schema3 nonchallenge settled")
                tracker.revoke()
                let r=tracker.report
                let stream=RDCFixtureNumericReceipt.Stream(receiptGate.metrics(receiptEpoch)!,
                    calibrationMatches:r.calibration,recognitionMisses:r.miss,recognitionSamples:r.sampled,
                    recognitionOver85MS:0,maximumRecognitionAgeNS:r.sampled>0 ? 2_000_000:nil,recognition:r)
                let store=RDCFixtureReceiptStore(directory:folder.appendingPathComponent(UUID().uuidString))
                let url=try store.save(route:route,outcome:.failed,captureActivated:true,visionRevision:1,
                    stream:stream,contacts:nil,feedback:noSamples)
                check(store.latestSavedReceipt()?.standardizedFileURL.path==url.standardizedFileURL.path,
                      "schema3 honest nonchallenge outcome recovers")
            }
            var revoked=RDCFixtureRecognitionAccounting()
            _=revoked.reserve(epoch:recognitionEpoch)!
            revoked.revoke()
            let revokedStream=RDCFixtureNumericReceipt.Stream(receiptGate.metrics(receiptEpoch)!,
                calibrationMatches:0,recognitionMisses:0,recognitionSamples:0,recognitionOver85MS:0,
                maximumRecognitionAgeNS:nil,recognition:revoked.report)
            let revokedStore=RDCFixtureReceiptStore(directory:folder.appendingPathComponent("revoked"))
            let revokedURL=try revokedStore.save(route:route,outcome:.finished,captureActivated:true,
                visionRevision:1,stream:revokedStream,contacts:nil,feedback:noSamples)
            check(revokedStore.latestSavedReceipt()?.standardizedFileURL.path==revokedURL.standardizedFileURL.path,
                  "schema3 revoked unsampled delivery recovers")
        }
        let deviceText=validText
            .replacingOccurrences(of:"\"appVersion\" : \"host-test\"",with:"\"appVersion\" : \"0.1.2\"")
            .replacingOccurrences(of:"\"buildVersion\" : \"host-test\"",with:"\"buildVersion\" : \"3\"")
        precondition(deviceText != validText)
        let deviceReceipt=try fixtureFile(Data(deviceText.utf8))
        check(qa.latestSavedReceipt()?.standardizedFileURL.path==deviceReceipt.standardizedFileURL.path,
              "valid device-version receipt remains recoverable")
        let duplicateLink=qaRoot.appendingPathComponent("fixture-"+UUID().uuidString+".json")
        try FileManager.default.createSymbolicLink(at:duplicateLink,withDestinationURL:deviceReceipt)
        check(qa.latestSavedReceipt()?.standardizedFileURL.path==deviceReceipt.standardizedFileURL.path,
              "symlink with canonical filename never selected")
        try FileManager.default.removeItem(at:duplicateLink)
        try FileManager.default.removeItem(at:deviceReceipt)
        let invalid=try fixtureFile(Data("{}".utf8))
        try FileManager.default.removeItem(at:valid)
        check(qa.latestSavedReceipt()==nil,"no valid receipt returns none")
        try FileManager.default.removeItem(at:invalid)
        print("PASS assertions=\(checks) host_receipts_only=true physical_input=false physical_capture=false")
    }
}
