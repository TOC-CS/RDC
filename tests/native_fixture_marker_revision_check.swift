import Foundation
import CoreGraphics
import CoreImage
import CoreVideo
import ImageIO
import Vision

@main struct Accuracy {
    static func main() throws {
        let context=CIContext()
        let token=RDCFixtureChallenge(nonce:UUID(),sequence:1)
        let other=RDCFixtureChallenge(nonce:token.nonce,sequence:2)
        let expected=token.payload
        let marker=CIImage(cgImage:try RDCFixtureMarker.challengeImage(token))
        let alternate=CIImage(cgImage:try RDCFixtureMarker.challengeImage(other))
        let unrelated=CIFilter(name:"CIQRCodeGenerator",parameters:["inputMessage":Data("UNRELATED-FIXTURE".utf8),"inputCorrectionLevel":"M"])!.outputImage!
        let revisions=[RDCFixtureMarker.recognitionRevision,VNDetectBarcodesRequest.defaultRevision]
        precondition(RDCFixtureMarker.preferredRevision(supported:IndexSet([1,4]),defaultRevision:4)==1)
        precondition(RDCFixtureMarker.preferredRevision(supported:IndexSet([3,4]),defaultRevision:4)==4)
        print("fixture_selected_revision=\(revisions[0]) platform_default=\(revisions[1])")
        var cases=0
        var differences=0
        var defaultPass=0
        var candidatePass=0
        var ambiguityFailures=0
        func canvas(_ images:[(CIImage,CGRect)],size:CGSize)->CVPixelBuffer {
            let bounds=CGRect(origin:.zero,size:size)
            var combined=CIImage(color:.white).cropped(to:bounds)
            for (image,rect) in images {
                let t=image.transformed(by:CGAffineTransform(translationX:-image.extent.minX,y:-image.extent.minY))
                    .transformed(by:CGAffineTransform(scaleX:rect.width/image.extent.width,y:rect.height/image.extent.height))
                    .transformed(by:CGAffineTransform(translationX:rect.minX,y:rect.minY))
                combined=t.composited(over:combined)
            }
            var pixels:CVPixelBuffer?
            precondition(CVPixelBufferCreate(kCFAllocatorDefault,Int(size.width),Int(size.height),kCVPixelFormatType_32BGRA,[kCVPixelBufferIOSurfacePropertiesKey: [:]] as CFDictionary,&pixels)==kCVReturnSuccess)
            context.render(combined,to:pixels!,bounds:bounds,colorSpace:CGColorSpaceCreateDeviceRGB())
            return pixels!
        }
        func check(_ name:String,_ buffer:CVPixelBuffer,orientation:CGImagePropertyOrientation,truth:String?) throws {
            var decisions=[String?]()
            let candidate=try RDCFixtureMarker.recognize(pixelBuffer:buffer,orientation:orientation)
            decisions.append(candidate.challenge?.payload)
            for revision in revisions.dropFirst() {
                let request=VNDetectBarcodesRequest()
                request.revision=revision
                request.symbologies=[.qr]
                try VNImageRequestHandler(cvPixelBuffer:buffer,orientation:orientation,options:[:]).perform([request])
                let values=request.results ?? []
                let payload=values.count==1 ? values[0].payloadStringValue:nil
                decisions.append(payload.flatMap{RDCFixtureChallenge(payload:$0)}?.payload)
            }
            cases+=1
            if decisions[0]==truth {candidatePass+=1}
            if decisions[1]==truth {defaultPass+=1}
            if decisions[0] != decisions[1] {differences+=1;print("difference: \(name)")}
            if truth==nil && decisions[0] != nil {ambiguityFailures+=1;print("candidate false acceptance: \(name)")}
        }
        let size=CGSize(width:640,height:480)
        for edge in [100,140,180,240,300] {
            for x in [16,320] {
                let p=canvas([(marker,CGRect(x:x,y:60,width:edge,height:edge))],size:size)
                for direction in [CGImagePropertyOrientation.up,.down,.left,.right] {
                    try check("single-\(edge)-\(x)-\(direction.rawValue)",p,orientation:direction,truth:expected)
                }
            }
        }
        try check("blank",canvas([],size:size),orientation:.up,truth:nil)
        try check("unrelated",canvas([(unrelated,CGRect(x:30,y:30,width:300,height:300))],size:size),orientation:.up,truth:nil)
        for edge in [180,240,280] {
            let p=canvas([(marker,CGRect(x:10,y:50,width:edge,height:edge)),(alternate,CGRect(x:330,y:50,width:edge,height:edge))],size:size)
            for direction in [CGImagePropertyOrientation.up,.down,.left,.right] {
                try check("multiple-\(edge)-\(direction.rawValue)",p,orientation:direction,truth:nil)
            }
        }
        for direction in [CGImagePropertyOrientation.up,.down,.left,.right] {
            let mixed=canvas([(marker,CGRect(x:16,y:50,width:240,height:240)),(unrelated,CGRect(x:330,y:50,width:240,height:240))],size:size)
            try check("mixed unrelated-\(direction.rawValue)",mixed,orientation:direction,truth:nil)
        }
        print("cases=\(cases) candidate_correct=\(candidatePass) default_correct=\(defaultPass) differences=\(differences) candidate_false_acceptance=\(ambiguityFailures)")
        precondition(ambiguityFailures==0 && candidatePass==cases && defaultPass==cases && differences==0,"candidate lacks parity")
        print("PASS synthetic fixture accuracy parity; no physical qualification")
    }
}
