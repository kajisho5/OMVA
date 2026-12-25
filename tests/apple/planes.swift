// The samples of the pictures of a file as AVFoundation decodes them, and the shape in
// which Apple's players show them.
//
// Usage: planes <file>
//
// Prints the size of the pictures, the size by the shape of their samples, the size that the
// track has and the same turned by its matrix, and the digest of all pictures that
// convert states as `pictures.decoded`.
import AVFoundation

/// src/digest.rs.
struct Digest {
    var lanes: (UInt64, UInt64) = (0xCBF2_9CE4_8422_2325, 0x8422_2325_CBF2_9CE4)
    var bytes: [UInt8] = []

    mutating func mix(_ word: UInt64) {
        lanes.0 = (lanes.0 ^ word) &* 0x0000_0100_0000_01B3
        lanes.1 = (lanes.1 ^ ((word << 23 | word >> 41) ^ 0x9E37_79B9_7F4A_7C15)) &* 0xFF51_AFD7_ED55_8CCD
    }

    mutating func finish() -> String {
        let count = UInt64(bytes.count)
        let padded = bytes + [UInt8](repeating: 0, count: 8 - bytes.count % 8)
        padded.withUnsafeBytes { all in
            for at in stride(from: 0, to: all.count, by: 8) {
                let word = UInt64(littleEndian: all.loadUnaligned(fromByteOffset: at, as: UInt64.self))
                mix(at + 8 == all.count ? word ^ (count << 8 | count % 8) : word)
            }
        }
        let a = (lanes.0 ^ count) &* 0x0000_0100_0000_01B3
        let b = (lanes.1 ^ count) &* 0xFF51_AFD7_ED55_8CCD
        return [a, b].map { lane in
            let text = String(lane, radix: 16)
            return String(repeating: "0", count: 16 - text.count) + text
        }.joined()
    }
}

let asset = AVURLAsset(url: URL(fileURLWithPath: CommandLine.arguments[1]))
let track = try await asset.loadTracks(withMediaType: .video)[0]
let (natural, transform, formats) = try await track.load(.naturalSize, .preferredTransform, .formatDescriptions)
let stored = CMVideoFormatDescriptionGetDimensions(formats[0])
let shaped = CMVideoFormatDescriptionGetPresentationDimensions(formats[0], usePixelAspectRatio: true, useCleanAperture: true)
let shown = natural.applying(transform)
print("stored", stored.width, stored.height)
print("shaped", shaped.width, shaped.height)
print("natural", natural.width, natural.height)
print("shown", abs(shown.width), abs(shown.height))

let reader = try AVAssetReader(asset: asset)
let output = AVAssetReaderTrackOutput(track: track, outputSettings: [
    kCVPixelBufferPixelFormatTypeKey as String: kCVPixelFormatType_420YpCbCr8Planar
])
reader.add(output)
reader.startReading()
var all = Digest()
while let buffer = output.copyNextSampleBuffer() {
    guard let image = CMSampleBufferGetImageBuffer(buffer) else { continue }
    CVPixelBufferLockBaseAddress(image, .readOnly)
    var picture = Digest()
    for plane in 0..<3 {
        let (base, stride) = (CVPixelBufferGetBaseAddressOfPlane(image, plane)!, CVPixelBufferGetBytesPerRowOfPlane(image, plane))
        for y in 0..<CVPixelBufferGetHeightOfPlane(image, plane) {
            picture.bytes += UnsafeRawBufferPointer(start: base + y * stride, count: CVPixelBufferGetWidthOfPlane(image, plane))
        }
    }
    CVPixelBufferUnlockBaseAddress(image, .readOnly)
    all.bytes += picture.finish().utf8
}
if let error = reader.error { throw error }
print("digest", all.finish())
