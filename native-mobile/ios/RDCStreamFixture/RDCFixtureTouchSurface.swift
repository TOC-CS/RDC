import SwiftUI
import UIKit

// Public UIKit touch callbacks only. This fixture receives real contacts
// delivered to its own view; it never generates input or controls other apps.
struct RDCFixtureTouchSurface: UIViewRepresentable {
    let onBatch:(UInt64)->Void
    let onTelemetry:(RDCFixtureNumericReceipt.Contacts)->Void
    func makeUIView(context: Context) -> RDCFixtureContactView {
        let view=RDCFixtureContactView()
        view.onBatch=onBatch
        view.onTelemetry=onTelemetry
        return view
    }
    func updateUIView(_ uiView: RDCFixtureContactView, context: Context) {
        uiView.onBatch=onBatch
        uiView.onTelemetry=onTelemetry
    }
    static func dismantleUIView(_ uiView: RDCFixtureContactView, coordinator: ()) {
        uiView.onBatch=nil
        uiView.onTelemetry=nil
        uiView.stop()
    }
}

final class RDCFixtureContactView: UIView {
    var onBatch:((UInt64)->Void)?
    var onTelemetry:((RDCFixtureNumericReceipt.Contacts)->Void)?
    private var tracker = RDCFixtureContactTracker()
    private var identities: [ObjectIdentifier: Int] = [:]
    private var nextID = 1
    private var displayLink: CADisplayLink?
    private var drawnTargets: RDCFixtureTargets?
    private var oldBounds = CGRect.zero
    private var rejectedBatches = 0

    init() {
        super.init(frame:.zero)
        isMultipleTouchEnabled = true
        isExclusiveTouch = false
        isOpaque = false
        contentMode = .redraw
        isAccessibilityElement = true
        accessibilityIdentifier = "rdc.fixture.dual-contact-surface"
        accessibilityLabel = "Two independent moving touch targets"
        NotificationCenter.default.addObserver(self,
            selector:#selector(inactive),name:UIApplication.willResignActiveNotification,object:nil)
        NotificationCenter.default.addObserver(self,
            selector:#selector(resume),name:UIApplication.didBecomeActiveNotification,object:nil)
    }
    required init?(coder:NSCoder) { fatalError("Programmatic diagnostic view only") }

    private var field: CGRect {
        CGRect(x:8,y:24,width:max(0,bounds.width-16),height:max(0,bounds.height-52))
    }
    private var now: UInt64 { DispatchTime.now().uptimeNanoseconds }

    override func didMoveToWindow() {
        super.didMoveToWindow()
        if window == nil { stop() } else { resume() }
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        if oldBounds != bounds {
            clearContacts()
            oldBounds = bounds
            drawnTargets = nil
            setNeedsDisplay()
        }
    }

    @objc private func resume() {
        guard window != nil, UIApplication.shared.applicationState == .active,
              displayLink == nil else { return }
        let link = CADisplayLink(target:self,selector:#selector(tick))
        link.preferredFrameRateRange = CAFrameRateRange(minimum:30,maximum:60,preferred:60)
        link.add(to:.main,forMode:.common)
        displayLink = link
        setNeedsDisplay()
    }

    @objc private func inactive() { stop() }

    func stop() {
        displayLink?.invalidate()
        displayLink = nil
        clearContacts()
        drawnTargets = nil
        setNeedsDisplay()
    }

    private func clearContacts() {
        _ = tracker.cancelAll(at:now)
        identities.removeAll()
        updateAccessibility()
    }

    @objc private func tick() { setNeedsDisplay() }

    private func normalized(_ p:CGPoint, clamp:Bool) -> RDCFixturePoint? {
        let f=field
        guard f.width>0,f.height>0,p.x.isFinite,p.y.isFinite,
              clamp || f.contains(p) else { return nil }
        return RDCFixturePoint(x:min(1,max(0,Double((p.x-f.minX)/f.width))),
                               y:min(1,max(0,Double((p.y-f.minY)/f.height))))
    }

    private func receive(_ touches:Set<UITouch>,_ phase:RDCFixtureContactPhase) {
        guard displayLink != nil, drawnTargets != nil else { return }
        let receipt=now
        var events=[RDCFixtureContactEvent]()
        var next=identities
        for touch in touches {
            let key=ObjectIdentifier(touch)
            if phase == .began {
                // A touch beginning outside the labelled playfield is ignored.
                guard let p=normalized(touch.location(in:self),clamp:false) else {continue}
                guard next[key]==nil else { reject();return }
                next[key]=nextID
                events.append(.init(id:nextID,phase:phase,point:p))
                nextID+=1
            } else if let id=next[key] {
                // UIKit may retain a touch that has crossed the view edge;
                // motion is clipped to this fixture's displayed playfield.
                guard let p=normalized(touch.location(in:self),clamp:true) else {reject();return}
                events.append(.init(id:id,phase:phase,point:p))
                if phase == .ended || phase == .cancelled {next.removeValue(forKey:key)}
            }
        }
        guard !events.isEmpty else {return}
        guard tracker.apply(events,at:receipt,targets:drawnTargets) else {reject();return}
        identities=next
        if phase != .cancelled { onBatch?(receipt) }
        updateAccessibility()
        setNeedsDisplay()
    }

    private func reject() {
        rejectedBatches+=1
        clearContacts()
        setNeedsDisplay()
    }

    override func touchesBegan(_ touches:Set<UITouch>,with event:UIEvent?) {receive(touches,.began)}
    override func touchesMoved(_ touches:Set<UITouch>,with event:UIEvent?) {receive(touches,.moved)}
    override func touchesEnded(_ touches:Set<UITouch>,with event:UIEvent?) {receive(touches,.ended)}
    override func touchesCancelled(_ touches:Set<UITouch>,with event:UIEvent?) {receive(touches,.cancelled)}

    private func updateAccessibility() {
        let s=tracker.snapshot(at:now)
        accessibilityValue=s.diagnosticAccessibilityValue(rejectedBatches:rejectedBatches)
        onTelemetry?(RDCFixtureNumericReceipt.Contacts(s,rejectedBatches:rejectedBatches))
    }

    private func center(_ p:RDCFixturePoint) -> CGPoint {
        CGPoint(x:field.minX+CGFloat(p.x)*field.width,y:field.minY+CGFloat(p.y)*field.height)
    }

    override func draw(_ rect:CGRect) {
        guard let ctx=UIGraphicsGetCurrentContext(),field.width>0,field.height>0 else{return}
        let s=tracker.snapshot(at:now)
        UIColor.secondarySystemBackground.setFill()
        UIBezierPath(roundedRect:bounds,cornerRadius:10).fill()
        ctx.setFillColor(UIColor.systemGreen.withAlphaComponent(0.11).cgColor)
        ctx.fill(CGRect(x:field.minX,y:field.minY,width:field.width/2,height:field.height))
        ctx.setFillColor(UIColor.systemBlue.withAlphaComponent(0.11).cgColor)
        ctx.fill(CGRect(x:field.midX,y:field.minY,width:field.width/2,height:field.height))
        if displayLink != nil {
            let targets=RDCFixtureTargets.moving(at:now)
            let w=CGFloat(RDCFixtureTargets.radiusX)*field.width
            let h=CGFloat(RDCFixtureTargets.radiusY)*field.height
            for (target,color) in [(targets.left,UIColor.systemGreen),(targets.right,UIColor.systemBlue)] {
                let p=center(target)
                ctx.setFillColor(color.cgColor)
                ctx.fillEllipse(in:CGRect(x:p.x-w,y:p.y-h,width:2*w,height:2*h))
            }
            // This records the target submitted by draw, not an independently
            // verified physical-display timestamp or captured visual result.
            drawnTargets=targets
        }
        for contact in s.contacts {
            let p=center(contact.point)
            let dot=CGRect(x:p.x-5,y:p.y-5,width:10,height:10)
            ctx.setFillColor(UIColor.white.cgColor);ctx.fillEllipse(in:dot)
            ctx.setStrokeColor(UIColor.black.cgColor);ctx.setLineWidth(1.5);ctx.strokeEllipse(in:dot)
        }
        let style:[NSAttributedString.Key:Any] = [
            .font:UIFont.monospacedDigitSystemFont(ofSize:11,weight:.medium),
            .foregroundColor:UIColor.label
        ]
        ("L moves \(s.left.moves) / hits \(s.left.targetEntries)" as NSString)
            .draw(at:CGPoint(x:8,y:6),withAttributes:style)
        ("R moves \(s.right.moves) / hits \(s.right.targetEntries)" as NSString)
            .draw(at:CGPoint(x:field.midX+4,y:6),withAttributes:style)
        let footer=String(format:"Held %d/%d · overlap %.2f s · rejected %d",
                          s.contacts.count,s.peakContacts,Double(s.overlapNS)/1e9,rejectedBatches)
        (footer as NSString).draw(at:CGPoint(x:8,y:field.maxY+7),withAttributes:style)
    }
}
