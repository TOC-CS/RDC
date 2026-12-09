import RDCMobileStatus

func binding(_ hex: String) -> RdcStatusBinding {
    precondition(hex.utf8.count == 162)
    var b = RdcStatusBinding()
    withUnsafeMutableBytes(of: &b) { raw in
        for i in raw.indices {
            let start = hex.index(hex.startIndex, offsetBy: i * 2)
            raw[i] = UInt8(hex[start...hex.index(after: start)], radix: 16)!
        }
    }
    return b
}
precondition(MemoryLayout<RdcStatusInput>.size == 184)
precondition(MemoryLayout<RdcStatusReply>.size == 98)
let args = Array(CommandLine.arguments.dropFirst())
let first = String(repeating: "01", count: 81)
let second = String(repeating: "02", count: 80) + "01"
let rows = (args.isEmpty ? [first, second] : args).map(binding)
precondition(rows.count == 2)
for i in rows.indices {
    var x = RdcStatusInput()
    x.request = rows[i]
    x.observed = rows[i]
    x.access = UInt8(RDC_ALLOWED)
    x.state = UInt8(RDC_VERIFIED_TRUE)
    x.now_ms = 99
    x.deadline_ms = 100
    let original = renderMobileStatus(x)
    precondition(original.0 == RDC_REPLY_INSTALLED && !original.1.isEmpty)
    x.observed = rows[1-i]
    precondition(renderMobileStatus(x).0 == RDC_REPLY_UNVERIFIED)
    x.observed = rows[i]
    precondition(renderMobileStatus(x) == original)
    x.now_ms = 100
    precondition(renderMobileStatus(x).0 == RDC_REPLY_EXPIRED)
    x.access = UInt8(RDC_CONFIRM)
    precondition(renderMobileStatus(x).0 == RDC_REPLY_CONFIRM)
    x.cancelled = 1
    precondition(renderMobileStatus(x) == (UInt8(RDC_REPLY_CANCELLED), ""))
}
print("Swift passed both matched, crossed, restored, expired, confirmation and cancelled cases")
