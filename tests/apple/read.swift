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
