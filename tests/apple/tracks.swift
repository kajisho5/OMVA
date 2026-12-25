// The chapters, subtitles and timecodes of a file as AVFoundation reads them,
// the framework behind Apple's players.
//
// Usage: tracks <file>
//
// Prints for each chapter and each subtitle when it begins and ends, and its
// text, for each subtitle track that a player offers its language, and for a
// timecode track which picture it counts at the beginning.
import AVFoundation

/// The bytes of a sample.
func bytes(_ buffer: CMSampleBuffer) -> [UInt8] {
    guard let block = CMSampleBufferGetDataBuffer(buffer) else { return [] }
    var content = [UInt8](repeating: 0, count: CMBlockBufferGetDataLength(block))
    CMBlockBufferCopyDataBytes(block, atOffset: 0, dataLength: content.count, destination: &content)
    return content
}

/// All samples of a track that are not empty.
func samples(_ asset: AVAsset, _ track: AVAssetTrack) throws -> [CMSampleBuffer] {
    let reader = try AVAssetReader(asset: asset)
    let output = AVAssetReaderTrackOutput(track: track, outputSettings: nil)
    reader.add(output)
    reader.startReading()
    var found: [CMSampleBuffer] = []
    while let buffer = output.copyNextSampleBuffer() {
        if CMSampleBufferGetNumSamples(buffer) > 0 { found.append(buffer) }
    }
    if let error = reader.error { throw error }
    return found
}

let asset = AVURLAsset(url: URL(fileURLWithPath: CommandLine.arguments[1]),
                       options: [AVURLAssetPreferPreciseDurationAndTimingKey: true])
if let locale = try await asset.load(.availableChapterLocales).first {
    for group in try await asset.loadChapterMetadataGroups(withTitleLocale: locale, containingItemsWithCommonKeys: []) {
        var title = ""
        for item in group.items where title.isEmpty {
            title = try await item.load(.stringValue) ?? ""
        }
        print("chapter", group.timeRange.start.seconds, group.timeRange.end.seconds, title)
    }
}
for track in try await asset.loadTracks(withMediaType: .subtitle) {
    for buffer in try samples(asset, track) {
        let content = bytes(buffer)
        let start = CMSampleBufferGetOutputPresentationTimeStamp(buffer).seconds
        let end = start + CMSampleBufferGetOutputDuration(buffer).seconds
        let length = content.count < 2 ? 0 : Int(content[0]) << 8 | Int(content[1])
        if length > 0 { print("subtitle", start, end, String(decoding: content[2..<2 + length], as: UTF8.self)) }
    }
}
// What a player offers in its menu for subtitles. For each track AVFoundation has a
// second option, which shows forced subtitles only. Players leave it out of the menu.
if let group = try await asset.loadMediaSelectionGroup(for: .legible) {
    for option in group.options {
        let isForced = option.hasMediaCharacteristic(.containsOnlyForcedSubtitles)
        print(isForced ? "forced" : "option", 0, 0, option.extendedLanguageTag ?? "none")
    }
}
for track in try await asset.loadTracks(withMediaType: .timecode) {
    let segments = try await track.load(.segments)
    guard let segment = segments.first(where: { !$0.isEmpty }), let buffer = try samples(asset, track).first else { continue }
    let count = bytes(buffer).prefix(4).reduce(0) { $0 << 8 | Int($1) }
    print("timecode", segment.timeMapping.source.start.seconds, segment.timeMapping.target.start.seconds, count)
}
