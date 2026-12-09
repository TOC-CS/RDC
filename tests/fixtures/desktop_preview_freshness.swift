
@main
struct FreshnessTest {
    static func main() throws {
        let raw = FileHandle.standardInput.readDataToEndOfFile()
        var body = try JSONSerialization.jsonObject(with:raw) as! [String:Any]
        let v = Viewer(status:URL(fileURLWithPath:"/unused"),parent:getppid(),
                       preview:body["preview_id"] as! String, session:body["session_id"] as! String)
        v.announced = true
        func decoded(_ stamp:Double, _ start:Double? = nil) throws -> PreparedFrame {
            body["updated_at"]=stamp
            body["capture_monotonic"]=start
            return PreparedFrame.decode(try JSONSerialization.data(withJSONObject:body),
                                        preview:v.previewID,session:v.sessionID)
        }
        func empty() {
            precondition(!v.hasFrame && v.canvas.image == nil && v.canvas.cursor == nil)
        }
        // Legacy packets keep their original deadline even across a small clock correction.
        v.consume(try decoded(100),now:100,uptime:10)
        precondition(v.hasFrame && v.canvas.cursor != nil)
        v.consume(try decoded(99.5),now:101,uptime:11)
        precondition(v.lastStamp == 100)
        v.consume(try decoded(100),now:99.9,uptime:13)
        empty()
        // The shared clock includes capture, startup, queueing and decode.
        v.consume(try decoded(101,15),now:101,uptime:18)
        empty()
        v.consume(try decoded(102,18),now:102,uptime:19)
        precondition(v.hasFrame)
        v.consume(nil,now:102,uptime:21)
        empty()
        v.consume(try decoded(102,18),now:101.9,uptime:21)
        empty()
        // A fresh capture survives a real wall-clock correction.
        v.consume(try decoded(50,22),now:50,uptime:22)
        precondition(v.hasFrame && v.lastStamp == 50)
        body["session_id"]="other"
        v.consume(try decoded(51,23),now:51,uptime:23)
        empty()
        body["session_id"]=v.sessionID
        v.consume(try decoded(52,24),now:52,uptime:24)
        precondition(v.hasFrame)
        // The actual timer still clears expired pixels in AppKit tracking mode.
        v.installTimer()
        v.timer?.fireDate=Date()
        _ = RunLoop.main.run(mode:.eventTracking,before:Date().addingTimeInterval(0.4))
        empty()
        v.timer?.invalidate()
        print("freshness verified",frameClock())
    }
}
