import RDCMobileStatus

/// Render a host-validated observation. An empty message must stay silent.
/// The caller checks the current route, permissions and cancellation before presentation.
public func renderMobileStatus(_ input: RdcStatusInput) -> (code: UInt8, text: String) {
    var reply = rdc_mobile_status_v1(input)
    let n = Int(reply.length)
    guard n <= 96 else { return (0, "") }
    return withUnsafeBytes(of: &reply.text) { bytes in
        let text = String(decoding: bytes.prefix(n), as: UTF8.self)
        guard text.utf8.elementsEqual(bytes.prefix(n)) else { return (0, "") }
        return (reply.code, text)
    }
}
