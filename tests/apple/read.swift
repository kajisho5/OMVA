// The sound of a file as AVFoundation reads it, the framework behind Apple's
// players.
//
// Usage: read <file> <output>
//
// Writes the samples of the first sound track as 32-bit floats, interleaved.
import AVFoundation

let (file, output) = (CommandLine.arguments[1], CommandLine.arguments[2])
let asset = AVURLAsset(url: URL(fileURLWithPath: file), options: [AVURLAssetPreferPreciseDurationAndTimingKey: true])
let track = try await asset.loadTracks(withMediaType: .audio)[0]
let reader = try AVAssetReader(asset: asset)
let sound = AVAssetReaderTrackOutput(track: track, outputSettings: [
    AVFormatIDKey: kAudioFormatLinearPCM,
    AVLinearPCMBitDepthKey: 32,
    AVLinearPCMIsFloatKey: true,
    AVLinearPCMIsBigEndianKey: false,
    AVLinearPCMIsNonInterleaved: false,
])
reader.add(sound)
reader.startReading()
var samples = Data()
while let buffer = sound.copyNextSampleBuffer() {
    if let block = CMSampleBufferGetDataBuffer(buffer) { samples.append(try block.dataBytes()) }
}
if let error = reader.error { throw error }
try samples.write(to: URL(fileURLWithPath: output))
