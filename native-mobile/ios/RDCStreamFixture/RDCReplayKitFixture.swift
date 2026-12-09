import Foundation
import SwiftUI
import Combine
import CoreMedia
import CoreImage
import CoreVideo
import CoreFoundation
import ReplayKit

// Own-app compatibility diagnostic, selected by OS version before starting.
// No broadcast extension, remote capture, external pixels or input control.
@available(iOS, introduced: 17.0, deprecated: 27.0)
private final class RDCReplayKitFixtureSink: @unchecked Sendable {
    private let lock = NSLock()
    private let gate = RDCFixtureFrameGate(timeSource:.callbackReceipt)
    private let feedback:RDCFixtureFeedbackLedger
    private var token: UUID?
    private var lastToken: UUID?
    private var closed = false
    private var matches: UInt64 = 0
    private var misses: UInt64 = 0
    private var maxAge: UInt64 = 0
    private var accounting=RDCFixtureRecognitionAccounting()
    private var recognitionSamples:UInt64=0
    private var overBudget: UInt64 = 0
    private let terminal: @Sendable () -> Void
    private let wake = DispatchSource.makeUserDataAddSource(
        queue: DispatchQueue(label:"rdc.fixture.replaykit.vision",qos:.userInitiated))

    init(feedback:RDCFixtureFeedbackLedger,terminal: @escaping @Sendable () -> Void) {
        self.feedback=feedback
        self.terminal = terminal
        wake.setEventHandler { [weak self] in self?.consume() }
        wake.resume()
    }
    deinit { wake.cancel() }

    func activate() -> Bool {
        lock.lock();defer{lock.unlock()}
        guard !closed, token == nil,feedback.activate() else {return false}
        let t=gate.begin();token=t;lastToken=t
        return true
    }
    private func revokeLocked() {
        accounting.revoke()
        if let t=token {gate.invalidate(t)}
        closed=true;token=nil
        feedback.close(at:DispatchTime.now().uptimeNanoseconds)
    }
    func revoke() {
        lock.lock();defer{lock.unlock()};revokeLocked()
    }
    func receive(_ sample:CMSampleBuffer,type:RPSampleBufferType,error:Error?) {
        // Timestamp at the callback entry, before lock or metadata work.
        // mach_absolute_time matches the gate clock. It cannot establish
        // physical display time or ReplayKit delivery delay.
        let callbackEntry=mach_absolute_time()
        lock.lock()
        guard !closed else {lock.unlock();return}
        if error != nil {
            revokeLocked();lock.unlock();terminal();return
        }
        // ReplayKit can deliver app-audio samples even when the microphone is
        // disabled. Never retain, decode or forward any non-video sample.
        guard type == .video, let t=token else {lock.unlock();return}
        let attachment=CMGetAttachment(sample,key:RPVideoSampleOrientationKey as CFString,
                                       attachmentModeOut:nil)
        let orientation:Int?
        if let n=attachment as? NSNumber, CFGetTypeID(n) != CFBooleanGetTypeID(),
            n==NSNumber(value:n.intValue) {orientation=n.intValue}
        else {orientation=nil}
        let result=gate.offer(t,sample:sample,status:.complete,displayTicks:nil,callbackTicks:callbackEntry,orientation:orientation)
        if result == .revoked {revokeLocked()}
        lock.unlock()
        if result == .accepted {wake.add(data:1)}
        if result == .revoked {terminal()}
    }
    private func consume() {
        lock.lock()
        guard !closed,let t=token else {lock.unlock();return}
        guard let frame=gate.take(t) else {
            let fatal = !gate.isActive(t)
            if fatal {revokeLocked()}
            lock.unlock()
            if fatal {terminal()}
            return
        }
        guard let ticket=accounting.reserve(epoch:t) else {
            revokeLocked();lock.unlock();terminal();return
        }
        lock.unlock()
        let result=try? RDCFixtureMarker.recognize(pixelBuffer:frame.frame.pixelBuffer,
                                                   orientation:frame.orientation)
        lock.lock()
        guard !closed,token==t else{lock.unlock();return}
        guard let elapsed=gate.recognitionAge(t,frame:frame) else {
            _=accounting.finish(ticket:ticket,outcome:.invalidAge)
            revokeLocked();lock.unlock();terminal();return
        }
        recognitionSamples+=1
        maxAge=max(maxAge,elapsed)
        if elapsed>85_000_000 {overBudget+=1}
        let outcome:RDCFixtureRecognitionOutcome
        if let challenge=result?.challenge {
            outcome = .decoded(feedback.observeVerdict(challenge,at:DispatchTime.now().uptimeNanoseconds))
        } else if result?.matched==true {matches+=1;outcome = .calibration}
        else {misses+=1;outcome = .miss}
        let settled=accounting.finish(ticket:ticket,outcome:outcome)
        let fatal = !settled || accounting.report.rejectedClosed>0
        if fatal {revokeLocked()}
        lock.unlock()
        if fatal {terminal()}
    }
    func numericReport()->(stream:RDCFixtureNumericReceipt.Stream?,feedback:RDCFixtureFeedbackReport) {
        lock.lock();defer{lock.unlock()}
        let stream=lastToken.flatMap{gate.metrics($0)}.map { m in
            RDCFixtureNumericReceipt.Stream(m,calibrationMatches:matches,
                recognitionMisses:misses,recognitionSamples:recognitionSamples,
                recognitionOver85MS:overBudget,
                maximumRecognitionAgeNS:recognitionSamples>0 ? maxAge:nil,recognition:accounting.report)
        }
        return (stream,feedback.report(at:DispatchTime.now().uptimeNanoseconds))
    }
    func summary() -> String {
        lock.lock();defer{lock.unlock()}
        guard let t=lastToken,let m=gate.metrics(t) else{return "No capture samples"}
        return """
        Vision revision: \(RDCFixtureMarker.recognitionRevision)
        Video callbacks: \(m.complete)  Accepted: \(m.accepted)
        Delivered: \(m.delivered)  Superseded: \(m.superseded)
        Admission late: \(m.admissionLate)  Revoked: \(m.admissionRevoked)  Dropped: \(m.dropped)
        Delivery late: \(m.deliveryLate)  Revoked: \(m.deliveryRevoked)  Pending: \(m.pending)
        Max successful delivery (callback): \(m.delivered>0 ? String(format:"%.2f ms",Double(m.maximumDeliveryAgeNS)/1_000_000) : "No sample")
        Max attempted delivery (callback): \(m.deliveryAttemptAgeSamples>0 ? String(format:"%.2f ms",Double(m.maximumDeliveryAttemptAgeNS)/1_000_000) : "No sample")
        Matches: \(matches)  Misses: \(misses)
        Max callback-to-result: \(String(format:"%.2f",Double(maxAge)/1_000_000)) ms
        Results beyond 85 ms: \(overBudget)
        \(accounting.report.summary)
        Display-to-callback latency: unmeasured
        \(feedback.report(at:DispatchTime.now().uptimeNanoseconds).summary)
        """
    }
}

@available(iOS, introduced:17.0, deprecated:27.0)
@MainActor
private final class RDCReplayKitFixtureModel: NSObject, ObservableObject, RPScreenRecorderDelegate {
    enum Phase {case preparing,ready,starting,running,stopping,finished,failed}
    @Published private(set) var phase=Phase.preparing
    @Published private(set) var message="Preparing local calibration"
    @Published private(set) var marker:CGImage?
    @Published private(set) var metrics="No capture samples"
    @Published private(set) var preparationMS:Double?
    private var active=false
    private var prepared=false
    private var startPending=false
    private var stopWanted=false
    private var stopIssued=false
    private var sink:RDCReplayKitFixtureSink?
    private let feedback=RDCFixtureFeedbackLedger()
    private let receiptStore=RDCFixtureReceiptStore()
    private var attemptedCapture=false
    private var captureActivated=false
    private var latestContacts:RDCFixtureNumericReceipt.Contacts?
    private var terminalOutcome:RDCFixtureReceiptOutcome = .finished
    @Published private(set) var receiptURL:URL?
    @Published private(set) var receiptStatus=""
    var canShareReceipt:Bool {phase == .ready || phase == .finished || phase == .failed}

    func recordContacts(_ contacts:RDCFixtureNumericReceipt.Contacts) {
        guard phase != .stopping,phase != .finished,phase != .failed else{return}
        latestContacts=contacts
    }
    private func persist(_ outcome:RDCFixtureReceiptOutcome) {
        guard attemptedCapture else{return}
        let report=sink?.numericReport()
        let summary=RDCFixtureNumericReceipt.Feedback(report?.feedback ?? feedback.report(at:DispatchTime.now().uptimeNanoseconds))
        do {
            receiptURL=try receiptStore.save(route:.replayKitCallbackEntry,outcome:outcome,
                captureActivated:captureActivated,visionRevision:RDCFixtureMarker.recognitionRevision,
                stream:report?.stream,contacts:latestContacts,feedback:summary)
            receiptStatus=outcome == .stopPending ? "Local receipt saved; stop confirmation pending." : "Local numeric receipt saved."
        } catch {
            receiptStatus="Numeric receipt save failed; retain the displayed summary."
        }
    }
    private let recorder=RPScreenRecorder.shared()

    func prepare() {
        guard phase == .preparing,!prepared else{return};prepared=true
        receiptURL=receiptStore.latestSavedReceipt()
        if receiptURL != nil {receiptStatus="Previous local receipt available."}
        Task.detached(priority:.userInitiated) { [weak self] in
            do {
                let prepared=try RDCFixtureMarker.prepareCalibration()
                await self?.ready(prepared.image,elapsed:prepared.elapsedMS)
            } catch {await self?.failedPreparation()}
        }
    }
    private func ready(_ image:CGImage,elapsed:Double) {
        guard phase == .preparing else{return}
        marker=image;preparationMS=elapsed;phase = .ready
        message="Ready. Start explicitly to request in-app capture."
    }
    private func failedPreparation() {
        guard phase == .preparing else{return}
        phase = .failed;message="Calibration failed; no capture started."
    }
    func setScene(_ scene:ScenePhase) {
        active=scene == .active
        if scene == .background || (scene != .active && phase == .running) {
            stop("Fixture is no longer foreground.")
        }
    }
    func start() {
        guard active,phase == .ready else{return}
        attemptedCapture=true
        receiptURL=nil;receiptStatus=""
        guard recorder.isAvailable,!recorder.isRecording else {
            phase = .failed;message="Own-app capture unavailable or another recording is active."
            feedback.close(at:DispatchTime.now().uptimeNanoseconds)
            persist(.failed)
            return
        }
        recorder.isMicrophoneEnabled=false;recorder.isCameraEnabled=false
        recorder.delegate=self
        let output=RDCReplayKitFixtureSink(feedback:feedback,terminal:{ [weak self] in
            Task { @MainActor in self?.stop("Capture failed or frame admission was revoked.",outcome:.failed) }
        })
        sink=output;phase = .starting;startPending=true
        message="Waiting for the system capture start."
        recorder.startCapture(handler:{ [weak output] sample,type,error in
            output?.receive(sample,type:type,error:error)
        },completionHandler:{ [weak self] error in
            let success=error == nil
            Task { @MainActor in self?.started(success) }
        })
    }
    private func started(_ success:Bool) {
        guard startPending else{return};startPending=false
        if !success {
            sink?.revoke();recorder.delegate=nil
            phase = .failed;message="Capture refused or failed. No alternate route attempted."
            persist(.failed)
            return
        }
        guard !stopWanted,active,sink?.activate()==true else {
            stop("Capture revoked during start.");return
        }
        captureActivated=true
        phase = .running;message="Measuring consented own-app video callbacks."
    }
    func stop(_ reason:String="Stopped by owner.",outcome:RDCFixtureReceiptOutcome = .finished) {
        guard phase != .finished,phase != .failed else{return}
        if !stopWanted {terminalOutcome=outcome}
        let previouslyRunning=phase == .running || phase == .stopping
        stopWanted=true;sink?.revoke()
        feedback.close(at:DispatchTime.now().uptimeNanoseconds)
        if let sink {metrics=sink.summary()}
        if startPending {phase = .stopping;message="Waiting for original start outcome.";persist(.stopPending);return}
        guard previouslyRunning || recorder.isRecording && sink != nil else {
            recorder.delegate=nil;phase = .finished;message=reason;persist(terminalOutcome);return
        }
        guard !stopIssued else{return}
        stopIssued=true;phase = .stopping;message="Stopping the original capture."
        persist(.stopPending)
        recorder.stopCapture { [weak self] error in
            let success=error == nil
            Task { @MainActor in
                guard let self else{return}
                self.refresh()
                self.recorder.delegate=nil
                self.phase=success ? .finished : .failed
                self.message=success ? reason : "Stop not confirmed. Close the diagnostic app."
                self.persist(success ? self.terminalOutcome:.failed)
            }
        }
    }
    nonisolated func screenRecorderDidChangeAvailability(_ screenRecorder:RPScreenRecorder) {
        Task { @MainActor [weak self] in
            guard let self,!self.recorder.isAvailable else{return}
            self.stop("ReplayKit became unavailable.",outcome:.failed)
        }
    }
    func touchBatch(_ receipt:UInt64) {
        guard phase == .running,let challenge=feedback.issue(at:receipt) else{return}
        do {
            let image=try RDCFixtureMarker.challengeImage(challenge)
            guard feedback.markRendered(challenge) else{return}
            marker=image
        } catch {
            _=feedback.renderFailed(challenge)
        }
    }
    func refresh() {
        if let sink {metrics=sink.summary()}
        if phase == .running && !recorder.isRecording {
            sink?.revoke();recorder.delegate=nil
            phase = .finished;message="System capture ended."
            persist(.systemEnded)
        }
    }
}

@available(iOS, introduced:17.0, deprecated:27.0)
struct RDCReplayKitFixtureView:View {
    @Environment(\.scenePhase) private var scene
    @StateObject private var model=RDCReplayKitFixtureModel()
    private let refresh=Timer.publish(every:0.25,on:.main,in:.common).autoconnect()
    var body:some View {
        VStack(spacing:16) {
            Text("RDC Stream Diagnostic").font(.title2.bold())
            Text("Legacy own-app ReplayKit. Video stays on this device.").font(.caption)
            if let image=model.marker {
                Image(decorative:image,scale:1).resizable().interpolation(.none)
                    .scaledToFit().frame(maxWidth:240,maxHeight:240).padding(12).background(.white)
            }
            RDCFixtureTouchSurface(onBatch:model.touchBatch,onTelemetry:model.recordContacts).frame(height:150)
            Text(model.message).font(.subheadline)
            if let ms=model.preparationMS {
                Text(String(format:"Preparation: %.2f ms (outside capture loop)",ms)).font(.caption.monospacedDigit())
            }
            ScrollView {
                Text(model.metrics).font(.system(.caption,design:.monospaced))
                    .frame(maxWidth:.infinity,alignment:.leading)
            }.frame(maxHeight:190)
            HStack {
                Button("Start fixture capture"){model.start()}.buttonStyle(.borderedProminent)
                    .disabled(model.phase != .ready)
                Button("Stop"){model.stop()}.buttonStyle(.bordered)
                    .disabled(model.phase == .finished || model.phase == .failed)
            }
            if !model.receiptStatus.isEmpty {
                Text(model.receiptStatus).font(.caption)
            }
            if model.canShareReceipt,let url=model.receiptURL {
                ShareLink(item:url) {Label("Share local numeric receipt",systemImage:"square.and.arrow.up")}
                    .font(.caption)
            }
        }.padding(24)
        .onAppear {model.setScene(scene);model.prepare()}
        .onChange(of:scene){_,next in model.setScene(next)}
        .onReceive(refresh){_ in model.refresh()}
        .onDisappear{model.stop("Fixture closed.")}
    }
}
