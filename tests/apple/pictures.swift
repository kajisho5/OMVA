// The pictures of a file as AVFoundation shows them, the framework behind
// Apple's players.
//
// Usage: pictures <file> [<seconds>...]
//
// Prints whether the file can be played and how long it is, then the time and a
// digest of each picture in the order of playing, then what is on the screen at
// each of the times.
import AVFoundation
import CryptoKit

func text(_ digest: SHA256.Digest) -> String {
    digest.prefix(8).map { String(format: "%02x", $0) }.joined()
}

let arguments = CommandLine.arguments
let asset = AVURLAsset(url: URL(fileURLWithPath: arguments[1]), options: [AVURLAssetPreferPreciseDurationAndTimingKey: true])
print("playable", try await asset.load(.isPlayable))
print("duration", try await asset.load(.duration).seconds)

let track = try await asset.loadTracks(withMediaType: .video)[0]
let reader = try AVAssetReader(asset: asset)
let output = AVAssetReaderTrackOutput(track: track, outputSettings: [
    kCVPixelBufferPixelFormatTypeKey as String: kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange
])
reader.add(output)
reader.startReading()
while let buffer = output.copyNextSampleBuffer() {
    guard let image = CMSampleBufferGetImageBuffer(buffer) else { continue }
    CVPixelBufferLockBaseAddress(image, .readOnly)
    let (base, stride) = (CVPixelBufferGetBaseAddressOfPlane(image, 0)!, CVPixelBufferGetBytesPerRowOfPlane(image, 0))
    var hash = SHA256()
    for y in 0..<CVPixelBufferGetHeightOfPlane(image, 0) {
        hash.update(bufferPointer: UnsafeRawBufferPointer(start: base + y * stride, count: CVPixelBufferGetWidthOfPlane(image, 0)))
    }
    CVPixelBufferUnlockBaseAddress(image, .readOnly)
    print("read", CMSampleBufferGetOutputPresentationTimeStamp(buffer).seconds, text(hash.finalize()))
}
if let error = reader.error { throw error }

let generator = AVAssetImageGenerator(asset: asset)
generator.requestedTimeToleranceBefore = .zero
generator.requestedTimeToleranceAfter = .zero
for argument in arguments.dropFirst(2) {
    let time = CMTime(seconds: Double(argument)!, preferredTimescale: 600_000)
    do {
        let (image, actual) = try await generator.image(at: time)
        print("shown", actual.seconds, text(SHA256.hash(data: image.dataProvider!.data! as Data)))
    } catch {
        print("shown", "nothing", error.localizedDescription.replacingOccurrences(of: "\n", with: " "))
    }
}
