import Foundation

enum GatewayContract {
    enum Invalid: Error { case input }

    static func statusURL(_ input: String) throws -> URL {
        guard input.utf8.count <= 2048,
              var parts = URLComponents(string: input.trimmingCharacters(in: .whitespacesAndNewlines)),
              parts.scheme?.lowercased() == "https",
              let host = parts.host, !host.isEmpty,
              parts.user == nil, parts.password == nil,
              parts.query == nil, parts.fragment == nil,
              parts.percentEncodedPath.isEmpty || parts.percentEncodedPath == "/",
              parts.port.map({ (1...65535).contains($0) }) ?? true else { throw Invalid.input }
        parts.scheme = "https"
        parts.path = "/mobile/status"
        guard let url = parts.url else { throw Invalid.input }
        return url
    }

    static func token(_ input: String) throws -> String {
        let value = input.trimmingCharacters(in: .whitespacesAndNewlines)
        guard input.utf8.count <= 1024,
              (40...1024).contains(value.utf8.count),
              value.utf8.allSatisfy({ (65...90).contains($0) || (97...122).contains($0)
                                      || (48...57).contains($0) || $0 == 45 || $0 == 95 })
        else { throw Invalid.input }
        return value
    }

    struct Status: Decodable {
        let ok: Bool
        let online: Bool
        let pending_operations: Int64

        static func decode(_ data: Data) throws -> Status {
            guard data.count <= 8192 else { throw Invalid.input }
            let status = try JSONDecoder().decode(Self.self, from: data)
            guard status.ok, (0...9_007_199_254_740_991).contains(status.pending_operations)
            else { throw Invalid.input }
            return status
        }
    }
}

#if RDC_PACKAGED_STATUS
import RDCMobileStatus
#endif

/// Deliver one foreground response. Only a valid result can be spoken.
struct GatewayDelivery {
    let display: String
    let speech: String?

    static func make(receipt: GatewayContract.Status?, failure: String, speak: Bool,
                     request: UUID, current: UUID, active: Bool, cancelled: Bool) -> Self? {
        guard active, !cancelled, request == current else { return nil }
        guard let receipt, receipt.ok,
              (0...9_007_199_254_740_991).contains(receipt.pending_operations),
              let text = summary(receipt) else {
            return Self(display: failure, speech: nil)
        }
        return Self(display: text, speech: speak ? text : nil)
    }

    private static func summary(_ status: GatewayContract.Status) -> String? {
        #if RDC_PACKAGED_STATUS
        var reply = rdc_gateway_summary_v1(status.online ? 1 : 0, status.pending_operations)
        let count = Int(reply.length)
        guard reply.code == RDC_REPLY_GATEWAY, (1...96).contains(count) else { return nil }
        return withUnsafeBytes(of: &reply.text) { buffer in
            let bytes = buffer.prefix(count)
            guard bytes.allSatisfy({ (32...126).contains($0) }) else { return nil }
            return String(decoding: bytes, as: UTF8.self)
        }
        #else
        // The standalone SDK build has no XCFramework dependency.
        let relay = status.online ? "a connected relay" : "no connected relay"
        let noun = status.pending_operations == 1 ? "operation" : "operations"
        return "The gateway reported \(relay). \(status.pending_operations) pending \(noun)."
        #endif
    }
}

#if canImport(AVFoundation)
import AVFoundation

extension GatewayDelivery {
    func utterance() -> AVSpeechUtterance? {
        guard let speech else { return nil }
        let utterance = AVSpeechUtterance(string: speech)
        utterance.voice = AVSpeechSynthesisVoice(language: "en-US")
        return utterance
    }
}
#endif
