import Foundation
import CoreFoundation
import CoreMedia
import ScreenCaptureKit

/// Adapter for the separately consented own-app fixture. No exported pixels.
@available(iOS 27.0, *)
final class RDCFixtureCaptureSink: NSObject, SCStreamOutput, SCStreamDelegate, @unchecked Sendable {
    struct Report {
        let frames: RDCFixtureStreamMetrics?
        let recognized: UInt64
        let mismatched: UInt64
        let maximumProcessingMS: Double
        let maximumRecognitionAgeNS: UInt64
        let recognitionSamples:UInt64
        let recognitionOverBudget: UInt64
        let recognition:RDCFixtureRecognitionReport
        let feedback:RDCFixtureFeedbackReport
    }
    private let lock = NSLock()
    private let gate = RDCFixtureFrameGate()
    private let feedback:RDCFixtureFeedbackLedger
    private weak var boundStream: SCStream?
    private var token: UUID?
    private var lastToken: UUID?
    private var closed = false
    private var recognized: UInt64 = 0
    private var mismatched: UInt64 = 0
    private var maximumProcessingMS = 0.0
    private var maximumRecognitionAgeNS: UInt64 = 0
    private var accounting=RDCFixtureRecognitionAccounting()
    private var recognitionSamples:UInt64=0
    private var recognitionOverBudget: UInt64 = 0
    private let notifyTerminal: @Sendable () -> Void
    private let wake = DispatchSource.makeUserDataAddSource(
        queue: DispatchQueue(label: "rdc.fixture.vision", qos: .userInitiated))

    init(feedback:RDCFixtureFeedbackLedger,onTerminal: @escaping @Sendable () -> Void) {
        self.feedback=feedback
        self.notifyTerminal = onTerminal
        super.init()
        wake.setEventHandler { [weak self] in self?.consume() }
        wake.resume()
    }

    deinit { wake.cancel() }

    func bind(_ stream: SCStream) {
        lock.lock()
        defer { lock.unlock() }
        guard boundStream == nil, !closed else { return }
        boundStream = stream
    }

    func activate(_ stream: SCStream) -> Bool {
        lock.lock()
        defer { lock.unlock() }
        guard stream === boundStream, token == nil, !closed,
              feedback.activate() else { return false }
        let t = gate.begin()
        token = t
        lastToken = t
        return true
    }

    private func revokeLocked() {
        accounting.revoke()
        if let t = token { gate.invalidate(t) }
        token = nil
        closed = true
        feedback.close(at:DispatchTime.now().uptimeNanoseconds)
    }

    func revoke() {
        lock.lock()
        defer { lock.unlock() }
        revokeLocked()
    }

    private static func integer(_ value: Any?) -> Int? {
        guard let n = value as? NSNumber,
              CFGetTypeID(n) != CFBooleanGetTypeID(),
              n == NSNumber(value: n.intValue) else { return nil }
        return n.intValue
    }

    private static func ticks(_ value: Any?) -> UInt64? {
        guard let n = value as? NSNumber,
              CFGetTypeID(n) != CFBooleanGetTypeID(),
              n == NSNumber(value: n.uint64Value) else { return nil }
        return n.uint64Value
    }

    private static func frameStatus(_ value: Any?) -> RDCFixtureFrameStatus {
        guard let raw = integer(value), let s = SCFrameStatus(rawValue: raw) else {
            return .unknown
        }
        switch s {
        case .complete: return .complete
        case .idle: return .idle
        case .started: return .started
        case .blank: return .blank
        case .suspended: return .suspended
        case .stopped: return .stopped
        @unknown default: return .unknown
        }
    }

    func stream(_ stream: SCStream, didOutputSampleBuffer sampleBuffer: CMSampleBuffer,
                of type: SCStreamOutputType) {
        lock.lock()
        guard stream === boundStream, !closed, let t = token else {
            lock.unlock()
            return
        }
        if type != .screen {
            revokeLocked()
            lock.unlock()
            notifyTerminal()
            return
        }
        let attachments = CMSampleBufferGetSampleAttachmentsArray(
            sampleBuffer, createIfNecessary: false) as? [[SCStreamFrameInfo: Any]]
        let fields = attachments?.count == 1 ? attachments?.first : nil
        let admission = gate.offer(t, sample: sampleBuffer,
            status: Self.frameStatus(fields?[.status]),
            displayTicks: Self.ticks(fields?[.displayTime]),
            orientation: Self.integer(fields?[.videoOrientation]))
        if admission == .revoked { revokeLocked() }
        lock.unlock()

        // Coalescing wake-up: never create one queued Vision job per frame.
        if admission == .accepted { wake.add(data: 1) }
        if admission == .revoked { notifyTerminal() }
    }

    func stream(_ stream: SCStream, didStopWithError error: Error) {
        lock.lock()
        guard stream === boundStream, !closed else {
            lock.unlock()
            return
        }
        revokeLocked()
        lock.unlock()
        notifyTerminal()
    }

    private func consume() {
        lock.lock()
        guard let t=token,!closed else {lock.unlock();return}
        guard let value=gate.take(t) else {
            let fatal = !gate.isActive(t)
            if fatal {revokeLocked()}
            lock.unlock()
            if fatal {notifyTerminal()}
            return
        }
        guard let ticket=accounting.reserve(epoch:t) else {
            revokeLocked();lock.unlock();notifyTerminal();return
        }
        lock.unlock()

        // One native Vision pass in flight. The buffer remains inside the app.
        let result = try? RDCFixtureMarker.recognize(
            pixelBuffer: value.frame.pixelBuffer, orientation: value.orientation)
        lock.lock()
        guard token == t,!closed else {lock.unlock();return}
        guard let elapsed=gate.recognitionAge(t,frame:value) else {
            _=accounting.finish(ticket:ticket,outcome:.invalidAge)
            revokeLocked();lock.unlock();notifyTerminal();return
        }
        recognitionSamples += 1
        maximumRecognitionAgeNS = max(maximumRecognitionAgeNS, elapsed)
        if elapsed > 85_000_000 { recognitionOverBudget += 1 }
        let outcome:RDCFixtureRecognitionOutcome
        if let result {
            maximumProcessingMS = max(maximumProcessingMS, result.processingMS)
            if let challenge=result.challenge {
                outcome = .decoded(feedback.observeVerdict(challenge,at:DispatchTime.now().uptimeNanoseconds))
            } else if result.matched {recognized += 1;outcome = .calibration}
            else {mismatched += 1;outcome = .miss}
        } else {
            mismatched += 1;outcome = .miss
        }
        let settled=accounting.finish(ticket:ticket,outcome:outcome)
        let fatal = !settled || accounting.report.rejectedClosed>0
        if fatal {revokeLocked()}
        lock.unlock()
        if fatal {notifyTerminal()}
    }

    func report() -> Report {
        lock.lock()
        defer { lock.unlock() }
        return Report(frames: lastToken.flatMap { gate.metrics($0) },
                      recognized: recognized, mismatched: mismatched,
                      maximumProcessingMS: maximumProcessingMS,
                      maximumRecognitionAgeNS: maximumRecognitionAgeNS,
                      recognitionSamples:recognitionSamples,
                      recognitionOverBudget: recognitionOverBudget,
                      recognition:accounting.report,
                      feedback:feedback.report(at:DispatchTime.now().uptimeNanoseconds))
    }
}
