import Foundation
import CoreGraphics
import CoreImage
import CoreVideo
import ImageIO
import Vision

struct RDCFixtureMarkerResult {
    let matched: Bool
    let challenge: RDCFixtureChallenge?
    let processingMS: Double
}

enum RDCFixtureMarker {
    static let value = "RDC-FIXTURE-CALIBRATION-V1"
    enum Failure: Error { case markerUnavailable }

    // Standalone synthetic QR diagnostic only. On the host, revision 1
    // matched the platform default on the varied-image regression corpus.
    // Keep the platform default if the candidate revision is unavailable.
    static func preferredRevision(supported:IndexSet,defaultRevision:Int)->Int {
        supported.contains(1) ? 1 : defaultRevision
    }

    static let recognitionRevision=preferredRevision(
        supported:VNDetectBarcodesRequest.supportedRevisions,
        defaultRevision:VNDetectBarcodesRequest.defaultRevision)

    private static let challengeContext=CIContext()

    static func image(scale: Int = 12) throws -> CIImage {
        try image(payload:value,scale:scale)
    }

    private static func image(payload:String,scale:Int) throws -> CIImage {
        guard (1...32).contains(scale),
              let output = CIFilter(name: "CIQRCodeGenerator", parameters: [
                  "inputMessage": Data(payload.utf8), "inputCorrectionLevel": "M"
              ])?.outputImage else { throw Failure.markerUnavailable }
        return output.transformed(by: CGAffineTransform(scaleX: CGFloat(scale), y: CGFloat(scale)))
    }

    // A reusable Core Image context avoids per-challenge context startup.
    // The QR is a local synthetic receipt challenge, never user content.
    static func challengeImage(_ challenge:RDCFixtureChallenge) throws -> CGImage {
        let marker=try image(payload:challenge.payload,scale:12)
        let side=Int(marker.extent.width)+96
        let bounds=CGRect(x:0,y:0,width:side,height:side)
        let white=CIImage(color:CIColor.white).cropped(to:bounds)
        let composed=marker.transformed(by:CGAffineTransform(translationX:48,y:48))
            .composited(over:white).cropped(to:bounds)
        guard let rendered=challengeContext.createCGImage(composed,from:bounds)
        else {throw Failure.markerUnavailable}
        return rendered
    }

    static func prepareCalibration() throws -> (image: CGImage, elapsedMS: Double) {
        let start=DispatchTime.now().uptimeNanoseconds
        let marker=try image(scale:12)
        let side=Int(marker.extent.width)+96
        let bounds=CGRect(x:0,y:0,width:side,height:side)
        let white=CIImage(color:CIColor.white).cropped(to:bounds)
        let composed=marker.transformed(by:CGAffineTransform(translationX:48,y:48))
            .composited(over:white).cropped(to:bounds)
        let context=CIContext()
        guard let display=context.createCGImage(composed,from:bounds)
        else {throw Failure.markerUnavailable}
        var buffer:CVPixelBuffer?
        guard CVPixelBufferCreate(kCFAllocatorDefault,side,side,kCVPixelFormatType_32BGRA,
            [kCVPixelBufferIOSurfacePropertiesKey: [:]] as CFDictionary,&buffer)==kCVReturnSuccess,
            let buffer else {throw Failure.markerUnavailable}
        context.render(composed,to:buffer,bounds:bounds,colorSpace:CGColorSpaceCreateDeviceRGB())
        for _ in 0..<3 {
            guard try recognize(pixelBuffer:buffer,orientation:.up).matched
            else {throw Failure.markerUnavailable}
        }
        // Warm the unique-marker renderer and Vision path before capture.
        // This nonce is never issued by the consented touch ledger.
        let warmChallenge=RDCFixtureChallenge(nonce:UUID(),sequence:1)
        let warmImage=try challengeImage(warmChallenge)
        guard try recognize(image:warmImage).challenge==warmChallenge
        else {throw Failure.markerUnavailable}
        return (display,Double(DispatchTime.now().uptimeNanoseconds-start)/1_000_000)
    }

    private static func recognize(handler: VNImageRequestHandler) throws -> RDCFixtureMarkerResult {
        let start = DispatchTime.now().uptimeNanoseconds
        let request = VNDetectBarcodesRequest()
        request.revision = recognitionRevision
        request.symbologies = [.qr]
        try handler.perform([request])
        let values = request.results ?? []
        // Reject multiple barcodes. The only dynamic data returned is a
        // parsed synthetic fixture nonce/sequence, never recognized text.
        let payload=values.count == 1 ? values[0].payloadStringValue : nil
        let match=payload==value
        let challenge=payload.flatMap(RDCFixtureChallenge.init(payload:))
        let elapsed = DispatchTime.now().uptimeNanoseconds - start
        return RDCFixtureMarkerResult(matched:match,challenge:challenge,
                                      processingMS:Double(elapsed)/1_000_000)
    }

    static func recognize(image: CGImage) throws -> RDCFixtureMarkerResult {
        try recognize(handler: VNImageRequestHandler(cgImage: image, options: [:]))
    }

    static func recognize(pixelBuffer: CVPixelBuffer,
                          orientation: CGImagePropertyOrientation) throws -> RDCFixtureMarkerResult {
        try recognize(handler: VNImageRequestHandler(cvPixelBuffer: pixelBuffer,
                                                       orientation: orientation, options: [:]))
    }
}
