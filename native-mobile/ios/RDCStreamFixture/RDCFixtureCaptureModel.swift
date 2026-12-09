import Foundation
import SwiftUI
import CoreImage
import CoreVideo
import ScreenCaptureKit

/// One explicit, foreground-only own-app capture session. The separate
/// diagnostic bundle has no network transport, input service or remote API.
@available(iOS 27.0, *)
@MainActor
final class RDCFixtureCaptureModel: NSObject, ObservableObject, SCContentSharingPickerObserver {
    enum Phase: String {
        case preparing, ready, choosing, starting, running, stopping, finished, failed
    }
    @Published private(set) var phase = Phase.preparing
    @Published private(set) var status = "Preparing local Vision"
    @Published private(set) var marker: CGImage?
    @Published private(set) var preparationMS: Double?
    @Published private(set) var metricsText = "No capture samples"
    private var preparationStarted = false
    private var active = false
    private var observing = false
    private var selected: SCContentFilter?
    private var stream: SCStream?
    private var sink: RDCFixtureCaptureSink?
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
        guard phase != .stopping,phase != .finished,phase != .failed else {return}
        latestContacts=contacts
    }
    private func persist(_ outcome:RDCFixtureReceiptOutcome) {
        guard attemptedCapture else {return}
        let report=sink?.report()
        let stream=report.flatMap { r in
            r.frames.map { m in
                RDCFixtureNumericReceipt.Stream(m,calibrationMatches:r.recognized,
                    recognitionMisses:r.mismatched,recognitionSamples:r.recognitionSamples,
                    recognitionOver85MS:r.recognitionOverBudget,
                    maximumRecognitionAgeNS:r.recognitionSamples>0 ? r.maximumRecognitionAgeNS:nil,
                    recognition:r.recognition)
            }
        }
        let summary=RDCFixtureNumericReceipt.Feedback(report?.feedback ?? feedback.report(at:DispatchTime.now().uptimeNanoseconds))
        do {
            receiptURL=try receiptStore.save(route:.screenCaptureKitDisplay,outcome:outcome,
                captureActivated:captureActivated,visionRevision:RDCFixtureMarker.recognitionRevision,
                stream:stream,contacts:latestContacts,feedback:summary)
            receiptStatus=outcome == .stopPending ? "Local receipt saved; stop confirmation pending." : "Local numeric receipt saved."
        } catch {
            receiptStatus="Numeric receipt save failed; retain the displayed summary."
        }
    }
    private var stopWanted = false
    private var stopIssued = false
    private var startPending = false

    func prepare() {
        guard phase == .preparing, !preparationStarted else { return }
        preparationStarted = true
        receiptURL=receiptStore.latestSavedReceipt()
        if receiptURL != nil {receiptStatus="Previous local receipt available."}
        Task.detached(priority: .userInitiated) { [weak self] in
            do {
                let prepared = try RDCFixtureMarker.prepareCalibration()
                await self?.prepared(prepared.image, elapsed:prepared.elapsedMS)
            } catch {
                await self?.preparationFailed()
            }
        }
    }

    private func prepared(_ image: CGImage, elapsed: Double) {
        guard phase == .preparing else { return }
        marker = image
        preparationMS = elapsed
        phase = .ready
        status = "Ready. Choose Start, then approve Apple's own-app picker."
    }

    private func preparationFailed() {
        guard phase == .preparing else { return }
        phase = .failed
        status = "Local calibration initialization failed. No capture was started."
    }

    func setScene(_ scene: ScenePhase) {
        active = scene == .active
        if scene == .background ||
            (scene != .active && (phase == .running || phase == .starting)) {
            requestStop("Fixture is no longer foreground.")
        } else if active && phase == .choosing && selected != nil {
            beginSelected()
        }
    }

    func choose() {
        guard phase == .ready, active else { return }
        attemptedCapture=true
        receiptURL=nil;receiptStatus=""
        let picker = SCContentSharingPicker.shared
        guard picker.isAvailable else {
            phase = .failed
            status = "Screen capture is unavailable or not allowed on this device."
            feedback.close(at:DispatchTime.now().uptimeNanoseconds)
            persist(.failed)
            return
        }
        var settings = picker.defaultConfiguration
        settings.showsMicrophoneControl = false
        settings.showsCameraControl = false
        picker.defaultConfiguration = settings
        picker.add(self)
        observing = true
        picker.isActive = true
        phase = .choosing
        status = "Waiting for explicit system consent."
        picker.presentForCurrentApplication()
    }

    nonisolated func contentSharingPicker(_ picker: SCContentSharingPicker, didCancelFor stream: SCStream?) {
        Task { @MainActor [weak self] in self?.requestStop("Capture selection cancelled.",outcome:.cancelled) }
    }

    nonisolated func contentSharingPickerStartDidFailWithError(_ error: Error) {
        Task { @MainActor [weak self] in self?.requestStop("System capture picker failed.",outcome:.failed) }
    }

    nonisolated func contentSharingPicker(_ picker: SCContentSharingPicker,
        didUpdateWith filter: SCContentFilter, for stream: SCStream?) {
        Task { @MainActor [weak self] in self?.acceptSelection(filter, for: stream) }
    }

    private func acceptSelection(_ filter: SCContentFilter, for previous: SCStream?) {
        // No broad picker, no filter update, no fallback after refusal. The
        // picker API is the platform-provided current-application boundary.
        guard phase == .choosing, selected == nil, previous == nil,
              filter.style == .window, !filter.isCameraEnabled, !filter.isMicrophoneEnabled else {
            requestStop("Capture scope changed or was not the allowed fixture window.",outcome:.failed)
            return
        }
        selected = filter
        if active { beginSelected() }
    }

    private func beginSelected() {
        guard phase == .choosing, active, let filter = selected else { return }
        selected = nil
        let size = filter.contentRect.size
        guard size.width.isFinite, size.height.isFinite, size.width >= 1, size.height >= 1,
              size.width <= 16_384, size.height <= 16_384 else {
            requestStop("Capture geometry could not be verified.",outcome:.failed)
            return
        }
        let factor = min(1.0, 640.0/max(size.width,size.height))
        let config = SCStreamConfiguration()
        config.width = max(2, Int(size.width*factor)/2*2)
        config.height = max(2, Int(size.height*factor)/2*2)
        config.capturesAudio = false
        let output = RDCFixtureCaptureSink(feedback:feedback,onTerminal: { [weak self] in
            Task { @MainActor in self?.requestStop("Capture stopped or a frame safety check failed.",outcome:.failed) }
        })
        let capture = SCStream(filter:filter,configuration:config,delegate:output)
        output.bind(capture)
        do {
            try capture.addStreamOutput(output,type:.screen,
                sampleHandlerQueue:DispatchQueue(label:"rdc.fixture.capture",qos:.userInitiated))
        } catch {
            output.revoke()
            requestStop("Capture output initialization failed.",outcome:.failed)
            return
        }
        self.sink = output
        self.stream = capture
        phase = .starting
        startPending = true
        status = "Starting the consented fixture capture."
        let captureID = ObjectIdentifier(capture)
        capture.startCapture { [weak self] error in
            let success = error == nil
            Task { @MainActor in self?.startCompleted(captureID, succeeded:success) }
        }
    }

    private func startCompleted(_ captureID: ObjectIdentifier, succeeded: Bool) {
        guard let capture = stream, ObjectIdentifier(capture) == captureID,
              startPending else { return }
        startPending = false
        if !succeeded {
            sink?.revoke()
            phase = .failed
            status = "System capture could not start. No alternate capture attempted."
            removePicker()
            stream = nil
            persist(.failed)
            return
        }
        guard !stopWanted, active, phase == .starting, sink?.activate(capture) == true else {
            requestStop("Capture revoked before startup completed.")
            return
        }
        captureActivated=true
        phase = .running
        status = "Measuring own-app capture and local Vision."
    }

    func requestStop(_ reason: String = "Stopped by owner.",outcome:RDCFixtureReceiptOutcome = .finished) {
        guard phase != .finished, phase != .failed else { return }
        if !stopWanted {terminalOutcome=outcome}
        stopWanted = true
        selected = nil
        sink?.revoke()
        feedback.close(at:DispatchTime.now().uptimeNanoseconds)
        removePicker()
        refreshMetrics()
        if startPending {
            phase = .stopping
            status = "Frames revoked; waiting for original start outcome."
            persist(.stopPending)
            return
        }
        guard let capture = stream else {
            phase = .finished
            status = reason
            persist(terminalOutcome)
            return
        }
        guard !stopIssued else { return }
        stopIssued = true
        phase = .stopping
        status = "Stopping original capture."
        persist(.stopPending)
        let captureID = ObjectIdentifier(capture)
        capture.stopCapture { [weak self] error in
            let success = error == nil
            Task { @MainActor in
                guard let self, let current = self.stream,
                      ObjectIdentifier(current) == captureID else { return }
                self.refreshMetrics()
                // On unknown stop outcome, do not discard the retained original
                // stream reference or attempt another start.
                if success { self.stream = nil }
                self.phase = success ? .finished : .failed
                self.status = success ? reason : "Capture stop not confirmed. Close the diagnostic app."
                self.persist(success ? self.terminalOutcome:.failed)
            }
        }
    }

    private func removePicker() {
        guard observing else { return }
        let picker = SCContentSharingPicker.shared
        picker.remove(self)
        picker.isActive = false
        observing = false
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

    func refreshMetrics() {
        guard let r = sink?.report(), let m = r.frames else { return }
        func ageText(_ count:UInt64,_ maximum:UInt64)->String {
            count>0 ? String(format:"%.2f ms",Double(maximum)/1_000_000) : "No sample"
        }
        metricsText = """
        Complete: \(m.complete)  Accepted: \(m.accepted)
        Delivered: \(m.delivered)  Superseded: \(m.superseded)
        Admission late: \(m.admissionLate)  Revoked: \(m.admissionRevoked)  Dropped: \(m.dropped)
        Delivery late: \(m.deliveryLate)  Revoked: \(m.deliveryRevoked)  Pending: \(m.pending)
        Calibration matches: \(r.recognized)  Misses: \(r.mismatched)
        Max display-to-admission: \(ageText(m.admissionAgeSamples,m.maximumAdmissionAgeNS))
        Max successful delivery: \(ageText(m.delivered,m.maximumDeliveryAgeNS))
        Max attempted delivery: \(ageText(m.deliveryAttemptAgeSamples,m.maximumDeliveryAttemptAgeNS))
        Max Vision: \(String(format:"%.2f",r.maximumProcessingMS)) ms
        Max display-to-result: \(String(format:"%.2f",Double(r.maximumRecognitionAgeNS)/1_000_000)) ms
        Results beyond 85 ms: \(r.recognitionOverBudget)
        \(r.recognition.summary)
        \(r.feedback.summary)
        """
    }
}
