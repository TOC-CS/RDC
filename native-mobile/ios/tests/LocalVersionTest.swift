@main
struct VersionChecks {
    static func main() {
        let unknown = "The RDC Mobile version could not be verified."
        let valid = [("0.1.3", "4"), ("1", "1"), ("10.02", "001"), ("9999.0.0001", "123456789")]
        for (v,b) in valid {
            precondition(LocalVersion.message(version: v, build: b) == "RDC Mobile version \(v), build \(b).")
        }
        let bad: [String?] = [nil, "", "1.", ".1", "1..2", "1.2.3.4", "12345", "１", "-2", "1\n", " 1", "1 say hello", "1\u{0}2"]
        for v in bad { precondition(LocalVersion.message(version: v, build: "4") == unknown) }
        let builds: [String?] = [nil, "", "1234567890", "4.1", "٤", "+4", "4 ", "4\r", "4\nSpeak this"]
        for b in builds { precondition(LocalVersion.message(version: "0.1.3", build: b) == unknown) }
        print("Local version checks passed", valid.count + bad.count + builds.count)
    }
}
