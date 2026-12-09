import Foundation
import AVFoundation

// Exercise the actual utterance with the Mac synthesizer, without speaker output.
@main struct SpeechRenderTest {
    static func verify(_ url: URL) throws {
        let audio = try AVAudioFile(forReading: url)
        guard audio.length > 0, audio.processingFormat.channelCount > 0,
              let buffer = AVAudioPCMBuffer(pcmFormat: audio.processingFormat, frameCapacity: 4096)
        else { exit(5) }
        var peak: Float = 0
        while audio.framePosition < audio.length {
            try audio.read(into: buffer)
            guard buffer.frameLength > 0, let channels = buffer.floatChannelData else { exit(5) }
            for i in 0..<Int(buffer.frameLength) {
                let value = channels[0][i]
                guard value.isFinite else { exit(5) }
                peak = max(peak, abs(value))
            }
        }
        guard peak > 0 else { exit(5) }
        print("Verified", audio.length, "frames at", audio.processingFormat.sampleRate, "Hz, peak", peak)
    }

    static func main() throws {
        if CommandLine.arguments.count == 3 && CommandLine.arguments[1] == "--verify" {
            try verify(URL(fileURLWithPath: CommandLine.arguments[2]))
            return
        }
        let id = UUID()
        let receipt = GatewayContract.Status(ok: true, online: true, pending_operations: 1)
        func delivery(_ speak: Bool) -> GatewayDelivery {
            GatewayDelivery.make(receipt: receipt, failure: "Unavailable", speak: speak,
                                 request: id, current: id, active: true, cancelled: false)!
        }
        precondition(delivery(false).utterance() == nil)
        let utterance = delivery(true).utterance()!
        precondition(utterance.speechString == delivery(true).display)
        let synth = AVSpeechSynthesizer()
        let output = URL(fileURLWithPath: CommandLine.arguments[1])
        precondition(!FileManager.default.fileExists(atPath: output.path))
        var file: AVAudioFile?
        synth.write(utterance) { buffer in
            guard let pcm = buffer as? AVAudioPCMBuffer else { exit(2) }
            if pcm.frameLength == 0 {
                guard let frames = file?.length, frames > 0 else { exit(5) }
                file = nil
                do { try verify(output) } catch { exit(5) }
                print(utterance.speechString)
                exit(0)
            }
            do {
                if file == nil {
                    file = try AVAudioFile(forWriting: output, settings: pcm.format.settings,
                                           commonFormat: pcm.format.commonFormat,
                                           interleaved: pcm.format.isInterleaved)
                }
                try file!.write(from: pcm)
            } catch { exit(3) }
        }
        withExtendedLifetime(synth) { RunLoop.main.run(until: Date().addingTimeInterval(15)) }
        exit(4)
    }
}
