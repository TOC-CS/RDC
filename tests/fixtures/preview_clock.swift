
@main
struct Schedules {
    static func main() throws {
        let raw=FileHandle.standardInput.readDataToEndOfFile()
        let good=PreparedFrame.decode(raw,preview:"preview",session:"session")
        precondition(good.image != nil)
        let v=Viewer(status:URL(fileURLWithPath:"/unused"),parent:getppid(),preview:"preview",session:"session")
        v.announced=true
        var count=0
        for line in try String(contentsOfFile:CommandLine.arguments[1],encoding:.utf8).split(separator:"\n") {
            let a=line.split(separator:" ").map{Double($0)!/1000}
            var body=good.body
            body["capture_monotonic"]=a[0]
            body["updated_at"]=a[2]
            v.consume(PreparedFrame(body:body,image:good.image),now:a[3],uptime:a[1])
            let expected=a[4]>0
            precondition(v.hasFrame==expected && (v.canvas.image != nil)==expected && (v.canvas.cursor != nil)==expected)
            count+=1
        }
        print("verified",count)
    }
}
