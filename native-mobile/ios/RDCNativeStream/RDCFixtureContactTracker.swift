import Foundation

struct RDCFixturePoint: Equatable {
    let x: Double
    let y: Double
    var valid: Bool { x.isFinite && y.isFinite && (0...1).contains(x) && (0...1).contains(y) }
}
enum RDCFixtureLane: Equatable { case left, right }
enum RDCFixtureContactPhase: Equatable { case began, moved, ended, cancelled }

struct RDCFixtureContactEvent {
    let id: Int
    let phase: RDCFixtureContactPhase
    let point: RDCFixturePoint
}

// Normalized ellipses are identical in drawing and hit testing.
// They are fixture targets, not coordinates for third-party applications.
struct RDCFixtureTargets: Equatable {
    let left: RDCFixturePoint
    let right: RDCFixturePoint
    static let radiusX = 0.075
    static let radiusY = 0.17

    static func moving(at ns: UInt64) -> Self {
        let a = Double(ns % 4_000_000_000) / 4_000_000_000 * 2 * Double.pi
        let b = Double(ns % 5_000_000_000) / 5_000_000_000 * 2 * Double.pi
        return Self(left: .init(x:0.25+0.12*sin(a), y:0.5+0.27*cos(a)),
                    right:.init(x:0.75-0.12*sin(b), y:0.5-0.27*cos(b)))
    }

    func contains(_ point: RDCFixturePoint, lane: RDCFixtureLane) -> Bool {
        let target = lane == .left ? left : right
        guard point.valid, target.valid else { return false }
        let x = (point.x-target.x)/Self.radiusX
        let y = (point.y-target.y)/Self.radiusY
        return x*x+y*y <= 1
    }
}

struct RDCFixtureContactTracker {
    struct LaneStats: Equatable {
        fileprivate(set) var active = 0
        fileprivate(set) var began = 0
        fileprivate(set) var moves = 0
        fileprivate(set) var completed = 0
        fileprivate(set) var cancelled = 0
        fileprivate(set) var targetEntries = 0
        fileprivate(set) var travel = 0.0
    }
    struct VisibleContact: Equatable {
        let id: Int
        let lane: RDCFixtureLane
        let point: RDCFixturePoint
    }
    struct Snapshot: Equatable {
        let left: LaneStats
        let right: LaneStats
        let contacts: [VisibleContact]
        let peakContacts: Int
        let overlapNS: UInt64
    }
    private struct Contact {
        let lane: RDCFixtureLane
        var point: RDCFixturePoint
        var inside: Bool
    }

    private static let maxContacts = 10
    private var active: [Int: Contact] = [:]
    private var left = LaneStats()
    private var right = LaneStats()
    private var lastNS: UInt64?
    private var overlapNS: UInt64 = 0
    private var peakContacts = 0

    private func currentOverlap(at ns: UInt64) -> UInt64 {
        guard let lastNS, ns >= lastNS, left.active > 0, right.active > 0 else {
            return overlapNS
        }
        // Each completed interval lies within one monotonic clock domain.
        return overlapNS + (ns-lastNS)
    }

    private mutating func edit(_ lane: RDCFixtureLane, _ change: (inout LaneStats) -> Void) {
        if lane == .left { change(&left) } else { change(&right) }
    }

    // A callback batch is atomic. Never apply a partial simultaneous input
    // sample, guess a missing identity, or switch lanes on boundary crossing.
    mutating func apply(_ events: [RDCFixtureContactEvent], at ns: UInt64,
                        targets: RDCFixtureTargets?) -> Bool {
        guard !events.isEmpty, events.count <= Self.maxContacts,
              lastNS.map({ ns >= $0 }) ?? true,
              Set(events.map(\.id)).count == events.count,
              events.allSatisfy({ $0.id > 0 && $0.point.valid }) else { return false }
        var next = self
        next.overlapNS = currentOverlap(at:ns)
        next.lastNS = ns
        for event in events {
            switch event.phase {
            case .began:
                guard next.active[event.id] == nil else { return false }
                let lane: RDCFixtureLane = event.point.x < 0.5 ? .left : .right
                let inside = targets?.contains(event.point,lane:lane) ?? false
                next.active[event.id] = Contact(lane:lane,point:event.point,inside:inside)
                next.edit(lane) { stats in
                    stats.active += 1; stats.began += 1
                    if inside { stats.targetEntries += 1 }
                }
            case .moved:
                guard var contact = next.active[event.id] else { return false }
                let inside = targets?.contains(event.point,lane:contact.lane) ?? false
                let entered = inside && !contact.inside
                let distance = hypot(event.point.x-contact.point.x,event.point.y-contact.point.y)
                next.edit(contact.lane) { stats in
                    stats.moves += 1; stats.travel += distance
                    if entered { stats.targetEntries += 1 }
                }
                contact.point = event.point; contact.inside = inside
                next.active[event.id] = contact
            case .ended, .cancelled:
                guard let contact = next.active.removeValue(forKey:event.id) else { return false }
                next.edit(contact.lane) { stats in
                    stats.active -= 1
                    if event.phase == .ended { stats.completed += 1 }
                    else { stats.cancelled += 1 }
                }
            }
        }
        guard next.active.count <= Self.maxContacts else { return false }
        next.peakContacts = max(peakContacts,next.active.count)
        self = next
        return true
    }

    mutating func cancelAll(at ns: UInt64) -> Bool {
        guard lastNS.map({ ns >= $0 }) ?? true else { return false }
        if active.isEmpty { lastNS = ns; return true }
        return apply(active.map { id,contact in
            RDCFixtureContactEvent(id:id,phase:.cancelled,point:contact.point)
        },at:ns,targets:nil)
    }

    func snapshot(at ns: UInt64) -> Snapshot {
        Snapshot(left:left,right:right,contacts:active.map { id,contact in
            VisibleContact(id:id,lane:contact.lane,point:contact.point)
        }.sorted { $0.id < $1.id },peakContacts:peakContacts,overlapNS:currentOverlap(at:ns))
    }
}


// Numeric, fixture-only telemetry for the supported XCTest UI harness.
// No contact coordinates, screenshots, identifiers, or device data are exported.
extension RDCFixtureContactTracker.Snapshot {
    func diagnosticAccessibilityValue(rejectedBatches:Int)->String {
        [
            "schema=1",
            "left_began=\(left.began)", "right_began=\(right.began)",
            "left_moves=\(left.moves)", "right_moves=\(right.moves)",
            "left_entries=\(left.targetEntries)", "right_entries=\(right.targetEntries)",
            "left_completed=\(left.completed)", "right_completed=\(right.completed)",
            "left_cancelled=\(left.cancelled)", "right_cancelled=\(right.cancelled)",
            "active=\(contacts.count)", "peak=\(peakContacts)",
            "overlap_ns=\(overlapNS)", "rejected=\(rejectedBatches)"
        ].joined(separator:" ")
    }
}
