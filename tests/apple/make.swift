// Write a movie with AVFoundation, as the cameras and editors of Apple do.
//
// Usage: make <file> <mov|mp4|m4a> <h264|hevc|none> <seconds> [option ...]
//
// The picture shows its number as eight bars, from the lowest bit on the left
// (white is 1). The sound is a quiet tone with a click in the middle of each
// second. Options: fragments, timecode, metadata, rotated, late (the sound
// starts after half a second).
import AVFoundation

let arguments = CommandLine.arguments
let url = URL(fileURLWithPath: arguments[1])
let types: [String: AVFileType] = ["mov": .mov, "mp4": .mp4, "m4a": .m4a]
let codec = arguments[3]
let length = Double(arguments[4])!
let options = Set(arguments.dropFirst(5))
let (width, height, pictures, rate) = (320, 176, 30, 48000)

func time(_ value: Int, _ scale: Int) -> CMTime { CMTime(value: CMTimeValue(value), timescale: CMTimeScale(scale)) }

func check(_ status: OSStatus, _ what: String) {
    if status != noErr { fatalError("\(what): \(status)") }
}

func block(_ bytes: UnsafeRawBufferPointer) -> CMBlockBuffer {
    var block: CMBlockBuffer?
    check(CMBlockBufferCreateWithMemoryBlock(
        allocator: kCFAllocatorDefault, memoryBlock: nil, blockLength: bytes.count, blockAllocator: kCFAllocatorDefault,
        customBlockSource: nil, offsetToData: 0, dataLength: bytes.count, flags: 0, blockBufferOut: &block), "block")
    check(CMBlockBufferReplaceDataBytes(
        with: bytes.baseAddress!, blockBuffer: block!, offsetIntoDestination: 0, dataLength: bytes.count), "copy")
    return block!
}

func sound(from start: Int, count: Int, at shift: Int) -> CMSampleBuffer {
    var samples = [Int16](repeating: 0, count: 2 * count)
    for i in 0..<count {
        let n = start + i
        let tone = 0.05 * sin(2 * Double.pi * 440 * Double(n) / Double(rate))
        let value = Int16((n % rate == rate / 2 ? 0.8 : tone) * 32767)
        (samples[2 * i], samples[2 * i + 1]) = (value, value)
    }
    var stream = AudioStreamBasicDescription(
        mSampleRate: Double(rate), mFormatID: kAudioFormatLinearPCM,
        mFormatFlags: kLinearPCMFormatFlagIsSignedInteger | kLinearPCMFormatFlagIsPacked,
        mBytesPerPacket: 4, mFramesPerPacket: 1, mBytesPerFrame: 4, mChannelsPerFrame: 2, mBitsPerChannel: 16, mReserved: 0)
    var format: CMAudioFormatDescription?
    check(CMAudioFormatDescriptionCreate(
        allocator: kCFAllocatorDefault, asbd: &stream, layoutSize: 0, layout: nil, magicCookieSize: 0, magicCookie: nil,
        extensions: nil, formatDescriptionOut: &format), "format")
    var buffer: CMSampleBuffer?
    check(CMAudioSampleBufferCreateReadyWithPacketDescriptions(
        allocator: kCFAllocatorDefault, dataBuffer: samples.withUnsafeBytes(block), formatDescription: format!,
        sampleCount: count, presentationTimeStamp: time(start + shift, rate), packetDescriptions: nil,
        sampleBufferOut: &buffer), "sound")
    return buffer!
}

func picture(_ number: Int, _ pool: CVPixelBufferPool) -> CVPixelBuffer {
    var image: CVPixelBuffer?
    check(CVPixelBufferPoolCreatePixelBuffer(kCFAllocatorDefault, pool, &image), "picture")
    CVPixelBufferLockBaseAddress(image!, [])
    let (base, stride) = (CVPixelBufferGetBaseAddress(image!)!, CVPixelBufferGetBytesPerRow(image!))
    for y in 0..<height {
        for x in 0..<width {
            let value: UInt32 = number >> (8 * x / width) & 1 == 1 ? 0xffeb_ebeb : 0xff10_1010
            base.storeBytes(of: value, toByteOffset: y * stride + 4 * x, as: UInt32.self)
        }
    }
    CVPixelBufferUnlockBaseAddress(image!, [])
    return image!
}

func wait(_ input: AVAssetWriterInput) {
    var turns = 0
    while !input.isReadyForMoreMediaData {
        usleep(1000)
        turns += 1
        if turns > 20000 { fatalError("the writer does not take more data") }
    }
}

try? FileManager.default.removeItem(at: url)
let writer = try AVAssetWriter(outputURL: url, fileType: types[arguments[2]]!)
if options.contains("fragments") { writer.movieFragmentInterval = time(1, 1) }

var video: AVAssetWriterInput?
var images: AVAssetWriterInputPixelBufferAdaptor?
if codec != "none" {
    let input = AVAssetWriterInput(mediaType: .video, outputSettings: [
        AVVideoCodecKey: codec == "hevc" ? AVVideoCodecType.hevc : AVVideoCodecType.h264,
        AVVideoWidthKey: width,
        AVVideoHeightKey: height,
        AVVideoCompressionPropertiesKey: [AVVideoMaxKeyFrameIntervalKey: 30, AVVideoAllowFrameReorderingKey: true],
    ])
    if options.contains("rotated") {
        input.transform = CGAffineTransform(a: 0, b: 1, c: -1, d: 0, tx: CGFloat(height), ty: 0)
    }
    images = AVAssetWriterInputPixelBufferAdaptor(assetWriterInput: input, sourcePixelBufferAttributes: [
        kCVPixelBufferPixelFormatTypeKey as String: kCVPixelFormatType_32BGRA,
        kCVPixelBufferWidthKey as String: width,
        kCVPixelBufferHeightKey as String: height,
    ])
    writer.add(input)
    video = input
}
let audio = AVAssetWriterInput(mediaType: .audio, outputSettings: [
    AVFormatIDKey: kAudioFormatMPEG4AAC, AVSampleRateKey: rate, AVNumberOfChannelsKey: 2, AVEncoderBitRateKey: 128_000,
])
writer.add(audio)

var timecode: AVAssetWriterInput?
if options.contains("timecode") {
    let input = AVAssetWriterInput(mediaType: .timecode, outputSettings: nil)
    video?.addTrackAssociation(withTrackOf: input, type: AVAssetTrack.AssociationType.timecode.rawValue)
    writer.add(input)
    timecode = input
}
var metadata: AVAssetWriterInputMetadataAdaptor?
if options.contains("metadata") {
    let kind: [CFString: Any] = [
        kCMMetadataFormatDescriptionMetadataSpecificationKey_Identifier: "mdta/com.example.counter",
        kCMMetadataFormatDescriptionMetadataSpecificationKey_DataType: kCMMetadataBaseDataType_UTF8,
    ]
    var format: CMFormatDescription?
    check(CMMetadataFormatDescriptionCreateWithMetadataSpecifications(
        allocator: kCFAllocatorDefault, metadataType: kCMMetadataFormatType_Boxed,
        metadataSpecifications: [kind] as CFArray, formatDescriptionOut: &format), "metadata")
    let input = AVAssetWriterInput(mediaType: .metadata, outputSettings: nil, sourceFormatHint: format)
    if let video { input.addTrackAssociation(withTrackOf: video, type: AVAssetTrack.AssociationType.metadataReferent.rawValue) }
    metadata = AVAssetWriterInputMetadataAdaptor(assetWriterInput: input)
    writer.add(input)
}

guard writer.startWriting() else { fatalError("\(writer.error!)") }
writer.startSession(atSourceTime: .zero)
if let timecode {
    var format: CMTimeCodeFormatDescription?
    check(CMTimeCodeFormatDescriptionCreate(
        allocator: kCFAllocatorDefault, timeCodeFormatType: kCMTimeCodeFormatType_TimeCode32,
        frameDuration: time(1, pictures), frameQuanta: UInt32(pictures), flags: kCMTimeCodeFlag_24HourMax,
        extensions: nil, formatDescriptionOut: &format), "timecode")
    let first = UInt32(10 * 3600 * pictures).bigEndian
    var timing = CMSampleTimingInfo(
        duration: CMTime(seconds: length, preferredTimescale: 600), presentationTimeStamp: .zero, decodeTimeStamp: .invalid)
    var size = 4
    var buffer: CMSampleBuffer?
    check(CMSampleBufferCreateReady(
        allocator: kCFAllocatorDefault, dataBuffer: withUnsafeBytes(of: first, block), formatDescription: format,
        sampleCount: 1, sampleTimingEntryCount: 1, sampleTimingArray: &timing, sampleSizeEntryCount: 1,
        sampleSizeArray: &size, sampleBufferOut: &buffer), "timecode sample")
    wait(timecode)
    timecode.append(buffer!)
    timecode.markAsFinished()
}

let late = options.contains("late") ? rate / 2 : 0
let frames = Int(length * Double(pictures))
let step = rate / pictures
for n in 0..<frames {
    if let video, let images {
        wait(video)
        if !images.append(picture(n, images.pixelBufferPool!), withPresentationTime: time(n, pictures)) {
            fatalError("picture \(n): \(String(describing: writer.error))")
        }
    }
    if (n + 1) * step <= frames * step - late {
        wait(audio)
        if !audio.append(sound(from: n * step, count: step, at: late)) {
            fatalError("sound \(n): \(String(describing: writer.error))")
        }
    }
    if let metadata, n % 10 == 0 {
        let item = AVMutableMetadataItem()
        item.identifier = AVMetadataIdentifier(rawValue: "mdta/com.example.counter")
        item.dataType = kCMMetadataBaseDataType_UTF8 as String
        item.value = "\(n)" as NSString
        wait(metadata.assetWriterInput)
        metadata.append(AVTimedMetadataGroup(
            items: [item], timeRange: CMTimeRange(start: time(n, pictures), duration: time(10, pictures))))
    }
}
for input in writer.inputs where input !== timecode { input.markAsFinished() }
writer.endSession(atSourceTime: time(frames, pictures))
await writer.finishWriting()
if writer.status != .completed { fatalError("\(String(describing: writer.error))") }
