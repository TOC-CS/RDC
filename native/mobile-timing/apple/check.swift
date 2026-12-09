import RDCMobileTiming

func releases(_ a: [UInt32], _ b: [UInt32] = []) -> UInt64 {
    (a + b).withUnsafeBufferPointer { rdc_mobile_releases_v1($0.baseAddress, a.count, b.count) }
}
let m: UInt32 = 0x10000
let p: UInt32 = 0x20000
let short: [UInt32] = [m, 1, m+50, m+100, p, 2]
let long: [UInt32] = [m, 1, m+50, m+100, p, p, p+150, 2]
precondition(releases(long, short) == (UInt64(300) << 32) | 150)
precondition(releases(short, long) == (UInt64(150) << 32) | 300)
precondition(releases(short) == UInt64(150) << 32)
precondition(releases([m,1,m+50,m+100,m+100,p,2]) == UInt64(250) << 32)
precondition(releases(short + [2]) == 0)
precondition(releases([m,1,0xffffffff,2]) == 0)
precondition(rdc_mobile_releases_v1(nil, 4, 0) == 0)
print("Swift verified ordered, single, joined and malformed schedules")
