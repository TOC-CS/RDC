import Foundation

@main struct DeliveryTest {
    static func main() throws {
        let yes = try GatewayContract.Status.decode(Data(#"{"ok":true,"online":true,"pending_operations":1}"#.utf8))
        let no = try GatewayContract.Status.decode(Data(#"{"ok":true,"online":false,"pending_operations":0}"#.utf8))
        let current = UUID()
        func deliver(_ value: GatewayContract.Status?, _ requested: Bool, _ id: UUID? = nil,
                     _ active: Bool = true, _ cancelled: Bool = false) -> GatewayDelivery? {
            GatewayDelivery.make(receipt: value, failure: "Unavailable", speak: requested,
                                 request: id ?? current, current: current, active: active, cancelled: cancelled)
        }
        let spoken = deliver(yes, true)!
        precondition(spoken.display == "The gateway reported a connected relay. 1 pending operation.")
        precondition(spoken.speech == spoken.display)
        let quiet = deliver(no, false)!
        precondition(quiet.display == "The gateway reported no connected relay. 0 pending operations.")
        precondition(quiet.speech == nil && deliver(nil, true)?.speech == nil)
        precondition(deliver(yes, true, UUID()) == nil)
        precondition(deliver(yes, true, current, false) == nil)
        precondition(deliver(yes, true, current, true, true) == nil)
        let maximum = GatewayContract.Status(ok: true, online: false, pending_operations: 9_007_199_254_740_991)
        precondition(deliver(maximum, true)?.speech == "The gateway reported no connected relay. 9007199254740991 pending operations.")
        let bad = GatewayContract.Status(ok: false, online: true, pending_operations: 1)
        precondition(deliver(bad, true)?.speech == nil)
        print("Swift delivery passed for current, silent, stale, inactive, cancelled, failed and maximum cases")
    }
}
