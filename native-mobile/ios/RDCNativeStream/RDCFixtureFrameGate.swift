import Foundation
import CoreMedia
import CoreVideo
import ImageIO

enum RDCFixtureFrameStatus {
    case complete, idle, started, blank, suspended, stopped, unknown
}

enum RDCFixtureAdmission: Equatable {
    case accepted, ignored, dropped, revoked
}

enum RDCFixtureTimeSource: Equatable {
    case displayTime, callbackReceipt
}

struct RDCFixtureFrame {
    let frame: RDCNativeFrame
    let orientation: CGImagePropertyOrientation
    let referenceAgeNS: UInt64
    let timeSource: RDCFixtureTimeSource
    var displayAgeNS: UInt64? { timeSource == .displayTime ? referenceAgeNS : nil }
    fileprivate let sourceDisplayTicks: UInt64
    fileprivate let sourceEpoch: UUID
}

struct RDCFixtureStreamMetrics {
    let timeSource: RDCFixtureTimeSource
    fileprivate(set) var complete: UInt64 = 0
    fileprivate(set) var ignored: UInt64 = 0
    fileprivate(set) var accepted: UInt64 = 0
    fileprivate(set) var superseded: UInt64 = 0
    fileprivate(set) var dropped: UInt64 = 0
    fileprivate(set) var late: UInt64 = 0
    fileprivate(set) var delivered: UInt64 = 0
    // Admission and accepted-frame dispositions have independent denominators.
    fileprivate(set) var admissionLate: UInt64 = 0
    fileprivate(set) var admissionRevoked: UInt64 = 0
    fileprivate(set) var deliveryLate: UInt64 = 0
    fileprivate(set) var deliveryRevoked: UInt64 = 0
    fileprivate(set) var pending: UInt64 = 0
    fileprivate(set) var admissionAgeSamples: UInt64 = 0
    fileprivate(set) var deliveryAttemptAgeSamples: UInt64 = 0
    fileprivate(set) var maximumAdmissionAgeNS: UInt64 = 0
    // Successful deliveries only; failed measured attempts have their own max.
    fileprivate(set) var maximumDeliveryAgeNS: UInt64 = 0
    fileprivate(set) var maximumDeliveryAttemptAgeNS: UInt64 = 0
}

/// A bounded diagnostic boundary for a separately consented, RDC-owned
/// fixture source. Display time and current time use the same mach clock.
/// The gate does not establish app identity or request capture permission.
final class RDCFixtureFrameGate: @unchecked Sendable {
    private let lock = NSLock()
    private let slot = RDCNativeFrameSlot()
    private let clock: () -> UInt64
    private let ticksToNanoseconds: (UInt64) -> Double
    private var epoch: UUID?
    private var active = false
    private var slotToken: UUID?
    private var shape: (width: Int, height: Int, orientation: CGImagePropertyOrientation)?
    private var pendingDisplay: UInt64?
    private let timeSource: RDCFixtureTimeSource
    private var counters: RDCFixtureStreamMetrics
    static let maximumAgeNS: UInt64 = 50_000_000

    init(timeSource: RDCFixtureTimeSource = .displayTime,
         clock: @escaping () -> UInt64 = { mach_absolute_time() },
         ticksToNanoseconds: ((UInt64) -> Double)? = nil) {
        self.timeSource = timeSource
        self.counters = RDCFixtureStreamMetrics(timeSource:timeSource)
        self.clock = clock
        if let conversion = ticksToNanoseconds {
            self.ticksToNanoseconds = conversion
        } else {
            var timebase = mach_timebase_info_data_t()
            let ok = mach_timebase_info(&timebase) == KERN_SUCCESS && timebase.denom != 0
            let factor = ok ? Double(timebase.numer) / Double(timebase.denom) : Double.nan
            self.ticksToNanoseconds = { Double($0) * factor }
        }
    }

    func begin() -> UUID {
        lock.lock()
        defer { lock.unlock() }
        revokeLocked()
        let token = UUID()
        epoch = token
        slotToken = slot.begin()
        shape = nil
        pendingDisplay = nil
        counters = RDCFixtureStreamMetrics(timeSource:timeSource)
        active = true
        return token
    }

    private func age(_ timestamp: UInt64, _ now: UInt64) -> UInt64? {
        guard timestamp > 0, now >= timestamp else { return nil }
        let value = ticksToNanoseconds(now-timestamp)
        guard value.isFinite, value >= 0, value < Double(UInt64.max) else { return nil }
        return UInt64(value.rounded(.up))
    }

    private func revokeLocked() {
        if pendingDisplay != nil {
            counters.deliveryRevoked += 1
            counters.pending = 0
        }
        if let token = slotToken { slot.invalidate(token) }
        active = false
        slotToken = nil
        pendingDisplay = nil
        shape = nil
    }

    func invalidate(_ token: UUID) {
        lock.lock()
        defer { lock.unlock() }
        guard epoch == token else { return }
        revokeLocked()
    }

    @discardableResult
    func offer(_ token: UUID, sample: CMSampleBuffer, status: RDCFixtureFrameStatus,
               displayTicks: UInt64?, callbackTicks: UInt64? = nil,
               orientation: Int?) -> RDCFixtureAdmission {
        lock.lock()
        defer { lock.unlock() }
        guard epoch == token, active, let slotToken else { return .revoked }
        switch status {
        case .idle, .started:
            counters.ignored += 1
            return .ignored
        case .blank, .suspended, .stopped, .unknown:
            revokeLocked()
            return .revoked
        case .complete:
            counters.complete += 1
        }
        let reference: UInt64?
        switch timeSource {
        case .displayTime: reference = callbackTicks == nil ? displayTicks : nil
        case .callbackReceipt: reference = displayTicks == nil ? callbackTicks : nil
        }
        guard let reference,
              let elapsed = age(reference, clock()),
              let orientation, orientation > 0, orientation <= 8,
              let direction = CGImagePropertyOrientation(rawValue: UInt32(orientation)),
              [.up, .down, .left, .right].contains(direction),
              CMSampleBufferIsValid(sample), CMSampleBufferDataIsReady(sample),
              CMSampleBufferGetNumSamples(sample) == 1,
              let pixels = CMSampleBufferGetImageBuffer(sample) else {
            counters.admissionRevoked += 1
            revokeLocked()
            return .revoked
        }
        let width = CVPixelBufferGetWidth(pixels), height = CVPixelBufferGetHeight(pixels)
        let format = CVPixelBufferGetPixelFormatType(pixels)
        guard width > 0, height > 0, width <= 16_384, height <= 16_384,
              width * height <= 48_000_000,
              [kCVPixelFormatType_32BGRA, kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
               kCVPixelFormatType_420YpCbCr8BiPlanarFullRange].contains(format) else {
            counters.admissionRevoked += 1
            revokeLocked()
            return .revoked
        }
        if let old = shape {
            guard old.width == width, old.height == height, old.orientation == direction else {
                counters.admissionRevoked += 1
                revokeLocked()
                return .revoked
            }
        } else {
            shape = (width, height, direction)
        }
        counters.admissionAgeSamples += 1
        counters.maximumAdmissionAgeNS = max(counters.maximumAdmissionAgeNS, elapsed)
        guard elapsed <= Self.maximumAgeNS else {
            counters.admissionLate += 1
            counters.late += 1
            return .dropped
        }
        let presentation = CMSampleBufferGetPresentationTimeStamp(sample)
        guard presentation.isNumeric, presentation.epoch == 0 else {
            counters.admissionRevoked += 1
            revokeLocked()
            return .revoked
        }
        guard slot.offer(slotToken, sample: sample) else {
            counters.dropped += 1
            return .dropped
        }
        if pendingDisplay != nil { counters.superseded += 1 }
        pendingDisplay = reference
        counters.pending = 1
        counters.accepted += 1
        return .accepted
    }

    func take(_ token: UUID) -> RDCFixtureFrame? {
        lock.lock()
        defer { lock.unlock() }
        guard epoch == token, active, let slotToken,
              let display = pendingDisplay, let shape else { return nil }
        pendingDisplay = nil
        counters.pending = 0
        let result=slot.takeResult(slotToken)
        // A local residence expiry is expected under load. The source age
        // must independently agree; inconsistent clocks or missing frames
        // fail closed rather than manufacturing a measured timeout.
        guard let elapsed = age(display, clock()) else {
            counters.deliveryRevoked += 1
            revokeLocked()
            return nil
        }
        let frame:RDCNativeFrame
        switch result {
        case .frame(let value):
            frame=value
        case .expired where elapsed>Self.maximumAgeNS:
            counters.deliveryAttemptAgeSamples += 1
            counters.maximumDeliveryAttemptAgeNS=max(counters.maximumDeliveryAttemptAgeNS,elapsed)
            counters.deliveryLate += 1
            counters.late += 1
            return nil
        default:
            counters.deliveryRevoked += 1
            revokeLocked()
            return nil
        }
        counters.deliveryAttemptAgeSamples += 1
        counters.maximumDeliveryAttemptAgeNS = max(counters.maximumDeliveryAttemptAgeNS, elapsed)
        guard elapsed <= Self.maximumAgeNS else {
            counters.deliveryLate += 1
            counters.late += 1
            return nil
        }
        counters.maximumDeliveryAgeNS = max(counters.maximumDeliveryAgeNS, elapsed)
        counters.delivered += 1
        return RDCFixtureFrame(frame: frame, orientation: shape.orientation, referenceAgeNS: elapsed,
                               timeSource:timeSource, sourceDisplayTicks: display, sourceEpoch: token)
    }

    /// Same source clock and epoch, including time spent in local Vision.
    /// Diagnostic only; never converts an old frame into current authority.
    func recognitionAge(_ token: UUID, frame: RDCFixtureFrame) -> UInt64? {
        lock.lock()
        defer { lock.unlock() }
        guard epoch == token, active, frame.sourceEpoch == token,
              let elapsed = age(frame.sourceDisplayTicks, clock()),
              frame.timeSource == timeSource, elapsed >= frame.referenceAgeNS else { return nil }
        return elapsed
    }

    func metrics(_ token: UUID) -> RDCFixtureStreamMetrics? {
        lock.lock()
        defer { lock.unlock() }
        return epoch == token ? counters : nil
    }

    func isActive(_ token: UUID) -> Bool {
        lock.lock()
        defer { lock.unlock() }
        return epoch == token && active
    }
}
