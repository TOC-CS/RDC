import Foundation
import CoreMedia
import CoreVideo

/// An in-process handoff of an already authorized, app-owned video sample.
/// Holding the pixel-buffer reference preserves its lifetime without encoding
/// or copying image data. Producers must not mutate an offered buffer.
/// Neither the slot nor its epoch token grants screen capture or input access.
struct RDCNativeFrame {
    let pixelBuffer: CVPixelBuffer
    let presentationTime: CMTime
    let receivedAtNS: UInt64
}

struct RDCNativeFrameMetrics {
    fileprivate(set) var accepted: UInt64 = 0
    fileprivate(set) var superseded: UInt64 = 0
    fileprivate(set) var rejected: UInt64 = 0
    fileprivate(set) var expired: UInt64 = 0
    fileprivate(set) var consumed: UInt64 = 0
}

/// Latest-only, bounded ownership. One unread frame, no FIFO, no replay.
/// The 50 ms limit is measured from local receipt, not device render time.
/// A caller must separately establish its source/consent and end-to-end age.
final class RDCNativeFrameSlot {
    private let lock = NSLock()
    private let clock: () -> UInt64
    private var epoch: UUID?
    private var pending: RDCNativeFrame?
    private var lastPresentationTime: CMTime?
    private var counters = RDCNativeFrameMetrics()
    private static let maximumResidenceNS: UInt64 = 50_000_000
    private static let maximumPixels = 48_000_000
    private static let maximumDimension = 16_384

    init(clock: @escaping () -> UInt64 = { DispatchTime.now().uptimeNanoseconds }) {
        self.clock = clock
    }

    /// Start only for a separately authorized source. Revokes the old epoch.
    func begin() -> UUID {
        lock.lock()
        defer { lock.unlock() }
        let token = UUID()
        epoch = token
        pending = nil
        lastPresentationTime = nil
        counters = RDCNativeFrameMetrics()
        return token
    }

    @discardableResult
    func offer(_ token: UUID, sample: CMSampleBuffer) -> Bool {
        let received = clock()
        lock.lock()
        defer { lock.unlock() }
        guard epoch == token else { return false }

        guard CMSampleBufferIsValid(sample),
              CMSampleBufferDataIsReady(sample),
              CMSampleBufferGetNumSamples(sample) == 1,
              let pixels = CMSampleBufferGetImageBuffer(sample) else {
            counters.rejected += 1
            pending = nil
            return false
        }
        let pts = CMSampleBufferGetPresentationTimeStamp(sample)
        let width = CVPixelBufferGetWidth(pixels)
        let height = CVPixelBufferGetHeight(pixels)
        let format = CVPixelBufferGetPixelFormatType(pixels)
        guard pts.isNumeric, pts.epoch == 0,
              width > 0, height > 0,
              width <= Self.maximumDimension, height <= Self.maximumDimension,
              width * height <= Self.maximumPixels,
              format == kCVPixelFormatType_32BGRA ||
              format == kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange ||
              format == kCVPixelFormatType_420YpCbCr8BiPlanarFullRange else {
            counters.rejected += 1
            pending = nil
            return false
        }

        if let last = lastPresentationTime, CMTimeCompare(pts, last) <= 0 {
            counters.rejected += 1
            return false
        }
        let current = clock()
        guard current >= received,
              current - received <= Self.maximumResidenceNS else {
            counters.rejected += 1
            pending = nil
            return false
        }
        if pending != nil { counters.superseded += 1 }
        pending = RDCNativeFrame(pixelBuffer: pixels, presentationTime: pts, receivedAtNS: received)
        lastPresentationTime = pts
        counters.accepted += 1
        return true
    }

    enum TakeResult {
        case frame(RDCNativeFrame)
        case unavailable
        case expired
        case invalidClock
    }

    /// Consumes once. Distinguish ordinary expiry from invalid source state.
    func takeResult(_ token: UUID) -> TakeResult {
        lock.lock()
        defer { lock.unlock() }
        guard epoch == token, let frame = pending else { return .unavailable }
        pending = nil
        let current = clock()
        guard current >= frame.receivedAtNS else {
            counters.expired += 1
            return .invalidClock
        }
        guard current - frame.receivedAtNS <= Self.maximumResidenceNS else {
            counters.expired += 1
            return .expired
        }
        counters.consumed += 1
        return .frame(frame)
    }

    func take(_ token: UUID) -> RDCNativeFrame? {
        if case let .frame(frame)=takeResult(token) {return frame}
        return nil
    }

    func metrics(_ token: UUID) -> RDCNativeFrameMetrics? {
        lock.lock()
        defer { lock.unlock() }
        return epoch == token ? counters : nil
    }

    /// Call when the authorized producer stops, changes scope or loses consent.
    /// Delayed callbacks from that producer cannot revive the stream.
    func invalidate(_ token: UUID) {
        lock.lock()
        defer { lock.unlock() }
        guard epoch == token else { return }
        epoch = nil
        pending = nil
        lastPresentationTime = nil
    }
}
