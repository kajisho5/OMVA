// Read a file with AVFoundation, the framework behind the players of Apple.
//
// Usage: read <file> <folder>
//
// Prints one JSON object. The samples of each sound track go to
// <folder>/<number>.f32 (32-bit float, interleaved).
import AVFoundation

let arguments = CommandLine.arguments
let url = URL(fileURLWithPath: arguments[1])
let folder = arguments[2]

func seconds(_ time: CMTime) -> Double { time.isNumeric ? time.seconds : -1 }

func trim(_ buffer: CMSampleBuffer, _ key: CFString) -> Double {
    guard let value = CMGetAttachment(buffer, key: key, attachmentModeOut: nil) else { return 0 }
    return seconds(CMTimeMakeFromDictionary((value as! CFDictionary)))
}

func sound(_ asset: AVURLAsset, _ track: AVAssetTrack, _ path: String) throws -> [String: Any] {
    let reader = try AVAssetReader(asset: asset)
    let output = AVAssetReaderTrackOutput(track: track, outputSettings: [
        AVFormatIDKey: kAudioFormatLinearPCM,
        AVLinearPCMBitDepthKey: 32,
        AVLinearPCMIsFloatKey: true,
        AVLinearPCMIsBigEndianKey: false,
        AVLinearPCMIsNonInterleaved: false,
    ])
    reader.add(output)
    guard reader.startReading() else { throw reader.error! }
    var data = Data()
    var buffers: [[Any]] = []
    while let buffer = output.copyNextSampleBuffer() {
        if let block = CMSampleBufferGetDataBuffer(buffer) { data.append(try block.dataBytes()) }
        buffers.append([
            seconds(CMSampleBufferGetPresentationTimeStamp(buffer)),
            seconds(CMSampleBufferGetOutputPresentationTimeStamp(buffer)),
            CMSampleBufferGetNumSamples(buffer),
            trim(buffer, kCMSampleBufferAttachmentKey_TrimDurationAtStart),
            trim(buffer, kCMSampleBufferAttachmentKey_TrimDurationAtEnd),
        ])
    }
    try data.write(to: URL(fileURLWithPath: path))
    var result: [String: Any] = ["buffers": buffers, "status": reader.status.rawValue]
    if let error = reader.error { result["error"] = "\(error)" }
    return result
}

/// The number that a picture of make.swift shows.
func number(_ base: UnsafeRawPointer, _ stride: Int, _ width: Int, _ height: Int) -> Int {
    (0..<8).reduce(0) { sum, bit in
        let at = stride * (height / 2) + 4 * (width * (2 * bit + 1) / 16) + 1
        return base.load(fromByteOffset: at, as: UInt8.self) > 128 ? sum | 1 << bit : sum
    }
}

/// The decoded pictures: when each of them appears, and its number.
func pictures(_ asset: AVURLAsset, _ track: AVAssetTrack) throws -> [[Double]] {
    let reader = try AVAssetReader(asset: asset)
    let output = AVAssetReaderTrackOutput(track: track, outputSettings: [
        kCVPixelBufferPixelFormatTypeKey as String: kCVPixelFormatType_32BGRA
    ])
    reader.add(output)
    guard reader.startReading() else { throw reader.error! }
    var found: [[Double]] = []
    while let buffer = output.copyNextSampleBuffer() {
        guard let image = CMSampleBufferGetImageBuffer(buffer) else { continue }
        CVPixelBufferLockBaseAddress(image, .readOnly)
        let shown = number(CVPixelBufferGetBaseAddress(image)!, CVPixelBufferGetBytesPerRow(image),
                           CVPixelBufferGetWidth(image), CVPixelBufferGetHeight(image))
        CVPixelBufferUnlockBaseAddress(image, .readOnly)
        found.append([seconds(CMSampleBufferGetOutputPresentationTimeStamp(buffer)), Double(shown)])
    }
    if let error = reader.error { throw error }
    return found
}

/// The number of the picture that a player shows in the middle of each
/// thirtieth of a second.
func shown(_ asset: AVURLAsset, _ duration: Double) -> [Int] {
    let generator = AVAssetImageGenerator(asset: asset)
    generator.requestedTimeToleranceBefore = .zero
    generator.requestedTimeToleranceAfter = .zero
    let (width, height) = (320, 176)
    var pixels = [UInt8](repeating: 0, count: 4 * width * height)
    return (0..<Int((duration * 30).rounded())).map { k in
        let time = CMTime(value: CMTimeValue(2 * k + 1), timescale: 60)
        guard let image = try? generator.copyCGImage(at: time, actualTime: nil) else { return -1 }
        pixels.withUnsafeMutableBytes { bytes in
            let context = CGContext(data: bytes.baseAddress, width: width, height: height, bitsPerComponent: 8,
                                    bytesPerRow: 4 * width, space: CGColorSpaceCreateDeviceRGB(),
                                    bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)!
            context.draw(image, in: CGRect(x: 0, y: 0, width: width, height: height))
        }
        return pixels.withUnsafeBytes { number($0.baseAddress!, 4 * width, width, height) }
    }
}

var report: [String: Any] = [:]
do {
    let asset = AVURLAsset(url: url, options: [AVURLAssetPreferPreciseDurationAndTimingKey: true])
    report["duration"] = seconds(try await asset.load(.duration))
    var tracks: [[String: Any]] = []
    for (number, track) in try await asset.load(.tracks).enumerated() {
        let range = try await track.load(.timeRange)
        var entry: [String: Any] = [
            "type": track.mediaType.rawValue,
            "start": seconds(range.start),
            "duration": seconds(range.duration),
        ]
        entry["segments"] = try await track.load(.segments).map { s -> [Any] in
            [seconds(s.timeMapping.source.start), seconds(s.timeMapping.source.duration),
             seconds(s.timeMapping.target.start), seconds(s.timeMapping.target.duration), s.isEmpty]
        }
        if track.mediaType == .audio {
            entry["sound"] = try sound(asset, track, "\(folder)/\(number).f32")
        }
        if track.mediaType == .video {
            entry["pictures"] = try pictures(asset, track)
            entry["shown"] = shown(asset, try await asset.load(.duration).seconds)
        }
        tracks.append(entry)
    }
    report["tracks"] = tracks
} catch {
    report["error"] = "\(error)"
}
do {
    let file = try AVAudioFile(forReading: url)
    report["AVAudioFile"] = ["length": file.length, "rate": file.fileFormat.sampleRate]
} catch {
    report["AVAudioFile"] = "\(error)"
}
print(String(data: try! JSONSerialization.data(withJSONObject: report, options: [.sortedKeys]), encoding: .utf8)!)
