import Foundation

@main struct NativeFixtureContactsCheck {
    static func main() {
        var count = 0
        func check(_ value: @autoclosure () -> Bool, _ name: String) {
            count += 1
            guard value() else { print("FAIL \(name)"); exit(1) }
        }
        func point(_ x: Double, _ y: Double = 0.5) -> RDCFixturePoint {
            RDCFixturePoint(x: x, y: y)
        }
        func event(_ id: Int, _ phase: RDCFixtureContactPhase, _ x: Double,
                   _ y: Double = 0.5) -> RDCFixtureContactEvent {
            RDCFixtureContactEvent(id: id, phase: phase, point: point(x,y))
        }
        var tracker = RDCFixtureContactTracker()
        let targets = RDCFixtureTargets(left:point(0.25),right:point(0.75))
        check(tracker.apply([event(1,.began,0.25)], at:100, targets:targets), "left start")
        check(tracker.snapshot(at:100).left.active == 1, "left active")
        check(tracker.snapshot(at:100).left.targetEntries == 1, "left target entry")
        check(tracker.apply([event(2,.began,0.75)], at:200,targets:targets), "right start")
        check(tracker.snapshot(at:250).overlapNS == 50, "live overlap")
        check(tracker.snapshot(at:250).peakContacts == 2, "two contacts held")
        check(tracker.apply([event(1,.moved,0.35),event(2,.moved,0.65)],at:300,targets:targets), "paired moves")
        let moved = tracker.snapshot(at:300)
        check(abs(moved.left.travel - 0.10) < 0.000001, "left independent movement")
        check(abs(moved.right.travel - 0.10) < 0.000001, "right independent movement")
        check(moved.left.moves == 1 && moved.right.moves == 1, "both move counters")
        check(moved.overlapNS == 100, "completed overlap")
        check(tracker.apply([event(1,.moved,0.75)],at:400,targets:targets), "cross lane")
        check(tracker.snapshot(at:400).left.active == 1 && tracker.snapshot(at:400).right.active == 1, "lane follows identity")
        check(tracker.snapshot(at:400).left.targetEntries == 1, "other lane target not credited")
        check(tracker.apply([event(1,.moved,0.25)],at:500,targets:targets), "return to target")
        check(tracker.snapshot(at:500).left.targetEntries == 2, "reentry counted")
        check(tracker.apply([event(1,.moved,0.26)],at:600,targets:targets), "remain in target")
        check(tracker.snapshot(at:600).left.targetEntries == 2, "no duplicate hits")
        let before = tracker.snapshot(at:600)
        check(!tracker.apply([event(1,.moved,0.2),event(99,.moved,0.8)],at:700,targets:targets), "unknown move rejected")
        check(tracker.snapshot(at:600) == before, "batch rejected atomically")
        check(!tracker.apply([event(1,.moved,0.2),event(1,.ended,0.2)],at:700,targets:targets), "duplicate ID rejected")
        check(!tracker.apply([event(1,.began,0.2)],at:700,targets:targets), "duplicate begin rejected")
        check(!tracker.apply([event(2,.moved,Double.nan)],at:700,targets:targets), "nonfinite coordinate rejected")
        check(!tracker.apply([event(2,.moved,1.01)],at:700,targets:targets), "out of bounds rejected")
        check(!tracker.apply([event(2,.moved,0.7)],at:599,targets:targets), "backward timestamp rejected")
        check(!tracker.apply([],at:700,targets:targets), "empty batch rejected")
        check(tracker.snapshot(at:600) == before, "all invalid batches leave counters unchanged")
        check(tracker.apply([event(1,.ended,0.25)],at:800,targets:targets), "one finger lifts")
        check(tracker.snapshot(at:900).left.active == 0 && tracker.snapshot(at:900).right.active == 1, "right remains active")
        check(tracker.snapshot(at:900).overlapNS == 600, "overlap stops when first finger lifts")
        check(tracker.apply([event(2,.cancelled,0.65)],at:900,targets:targets), "right cancellation")
        check(tracker.snapshot(at:900).right.cancelled == 1, "cancel counted")
        check(tracker.snapshot(at:900).right.completed == 0, "cancel never counted as completion")
        check(tracker.snapshot(at:900).contacts.isEmpty, "no stuck touches")
        check(tracker.apply([event(1,.began,0.3),event(2,.began,0.8)],at:1000,targets:nil), "reused IDs after release")
        check(tracker.cancelAll(at:1200), "lifecycle cancellation")
        check(tracker.snapshot(at:1200).contacts.isEmpty, "lifecycle clears both")
        check(tracker.snapshot(at:1200).overlapNS == 800, "lifecycle accounts overlap")
        check(!tracker.cancelAll(at:1100), "backward lifecycle time rejected")
        check(!tracker.apply((1...11).map {event($0,.began,0.3)},at:1300,targets:nil), "bounded active state")
        check(tracker.snapshot(at:1300).contacts.isEmpty, "overflow is atomic")
        let t0 = RDCFixtureTargets.moving(at:0)
        let t1 = RDCFixtureTargets.moving(at:1_000_000_000)
        check(t0 != t1, "targets change over time")
        check(t0.left.x < 0.5 && t0.right.x >= 0.5, "targets in distinct lanes")
        check(t1.left.x < 0.5 && t1.right.x >= 0.5, "moving targets stay in lanes")
        check(targets.contains(point(0.25), lane:.left), "exact target hit")
        check(!targets.contains(point(0.35),lane:.left), "off target miss")
        check(!targets.contains(point(0.75),lane:.left), "other target miss")

        let diagnostic = tracker.snapshot(at:1200).diagnosticAccessibilityValue(rejectedBatches:3)
        check(diagnostic.contains("schema=1"),"versioned diagnostic value")
        check(diagnostic.contains("left_began=2") && diagnostic.contains("right_began=2"),"independent starts exposed")
        check(diagnostic.contains("left_completed=1") && diagnostic.contains("right_completed=0"),"completion separated")
        check(diagnostic.contains("left_cancelled=1") && diagnostic.contains("right_cancelled=2"),"cancellation separated")
        check(diagnostic.contains("active=0") && diagnostic.contains("peak=2"),"held and peak exposed")
        check(diagnostic.contains("overlap_ns=800") && diagnostic.contains("rejected=3"),"exact overlap and rejections exposed")

        var load = RDCFixtureContactTracker()
        check(load.apply([event(1,.began,0.2),event(2,.began,0.8)],at:0,targets:nil), "load begins")
        var times = [Double]()
        for step in 1...3600 {
            let time = UInt64(step) * 16_666_667
            let delta = Double(step % 20) / 100
            let start = DispatchTime.now().uptimeNanoseconds
            let accepted = load.apply([event(1,.moved,0.2+delta),event(2,.moved,0.8-delta)],at:time,targets:nil)
            times.append(Double(DispatchTime.now().uptimeNanoseconds-start)/1_000_000)
            check(accepted,"paired load batch")
        }
        let finish = UInt64(3600) * 16_666_667
        check(load.apply([event(1,.ended,0.2),event(2,.ended,0.8)],at:finish,targets:nil), "load ends")
        let report=load.snapshot(at:finish)
        check(report.left.moves==3600 && report.right.moves==3600,"no lost paired moves")
        check(report.overlapNS==finish && report.contacts.isEmpty,"no overlap gap or lingering contact")
        times.sort()
        print(String(format:"host paired contact accounting n=%d p50_ms=%.6f p95_ms=%.6f max_ms=%.6f",times.count,times[times.count/2],times[3419],times.last!))
        print("PASS assertions=\(count) physical_input=false physical_feedback=false")
    }
}
