import SwiftUI
import Combine

@main
struct RDCStreamFixtureApp: App {
    var body: some Scene {
        WindowGroup {
            if #available(iOS 27.0, *) {
                RDCStreamFixtureView()
            } else {
                RDCReplayKitFixtureView()
            }
        }
    }
}

@available(iOS 27.0, *)
private struct RDCStreamFixtureView: View {
    @Environment(\.scenePhase) private var scene
    @StateObject private var model = RDCFixtureCaptureModel()
    private let refresh = Timer.publish(every:0.25,on:.main,in:.common).autoconnect()

    var body: some View {
        VStack(spacing:16) {
            Text("RDC Native Stream Diagnostic").font(.title2.bold())
            Text("Consent-based capture of this fixture only. No images leave this app.")
                .font(.footnote).multilineTextAlignment(.center)
            if let marker = model.marker {
                Image(decorative:marker,scale:1)
                    .resizable().interpolation(.none).scaledToFit()
                    .frame(maxWidth:240,maxHeight:240)
                    .accessibilityLabel("Local calibration or touch receipt marker")
            }
            RDCFixtureTouchSurface(onBatch:model.touchBatch,onTelemetry:model.recordContacts).frame(height:150)
            Text(model.status).font(.subheadline).multilineTextAlignment(.center)
            if let ms = model.preparationMS {
                Text(String(format:"Preparation: %.2f ms (outside capture loop)",ms))
                    .font(.caption.monospacedDigit())
            }
            ScrollView {
                Text(model.metricsText).font(.system(.caption,design:.monospaced))
                    .frame(maxWidth:.infinity,alignment:.leading)
            }.frame(maxHeight:190)
            HStack {
                Button("Start fixture capture") { model.choose() }
                    .buttonStyle(.borderedProminent)
                    .disabled(model.phase != .ready)
                Button("Stop") { model.requestStop() }
                    .buttonStyle(.bordered)
                    .disabled(model.phase == .finished || model.phase == .failed)
            }
            if !model.receiptStatus.isEmpty {
                Text(model.receiptStatus).font(.caption)
            }
            if model.canShareReceipt,let url=model.receiptURL {
                ShareLink(item:url) {Label("Share local numeric receipt",systemImage:"square.and.arrow.up")}
                    .font(.caption)
            }
            Text("For another session, relaunch this standalone diagnostic.")
                .font(.caption).foregroundStyle(.secondary)
        }
        .padding(24)
        .onAppear { model.setScene(scene);model.prepare() }
        .onChange(of:scene) { _, next in model.setScene(next) }
        .onReceive(refresh) { _ in model.refreshMetrics() }
        .onDisappear { model.requestStop("Fixture closed.") }
    }
}
