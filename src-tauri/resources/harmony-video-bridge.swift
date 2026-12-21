import Foundation
import VideoToolbox
import CoreMedia
import CoreVideo
import Darwin
import ImageIO
import CoreGraphics
import CoreImage

// Normalizes Harmony video to browser-compatible H.264. A fresh still can
// initialize the encoder until the native stream delivers its first picture.
private func fail(_ message: String) -> Never {
    let value: [String: Any] = ["type": "error", "message": message]
    if let data = try? JSONSerialization.data(withJSONObject: value),
       let json = String(data: data, encoding: .utf8) {
        FileHandle.standardError.write(Data(("CCFLASH_HARMONY " + json + "\n").utf8))
    } else {
        FileHandle.standardError.write(Data(("Harmony video bridge: " + message + "\n").utf8))
    }
    exit(1)
}
private let outputLock = NSLock()
private func outputFrame(_ refcon: UnsafeMutableRawPointer?, _ frame: UnsafeMutableRawPointer?, _ status: OSStatus,
                    _ flags: VTEncodeInfoFlags, _ sample: CMSampleBuffer?) {
    guard status == noErr else { fail("编码失败（\(status)）") }
    guard let sample, let block = CMSampleBufferGetDataBuffer(sample), let format = CMSampleBufferGetFormatDescription(sample) else { return }
    let attachments = CMSampleBufferGetSampleAttachmentsArray(sample, createIfNecessary: false) as? [[CFString: Any]]
    let keyframe = attachments?.first?[kCMSampleAttachmentKey_NotSync] as? Bool != true
    var bytes = Data(); let marker = Data([0, 0, 0, 1])
    if keyframe {
        for index in 0..<2 {
            var pointer: UnsafePointer<UInt8>?; var size = 0
            guard CMVideoFormatDescriptionGetH264ParameterSetAtIndex(format, parameterSetIndex: index, parameterSetPointerOut: &pointer, parameterSetSizeOut: &size, parameterSetCountOut: nil, nalUnitHeaderLengthOut: nil) == noErr, let pointer else { fail("缺少编码参数") }
            bytes.append(marker); bytes.append(pointer, count: size)
        }
    }
    let length = CMBlockBufferGetDataLength(block)
    guard length > 0, length < 16 * 1024 * 1024 else { fail("编码帧大小无效") }
    var avcc = Data(count: length)
    guard avcc.withUnsafeMutableBytes({ CMBlockBufferCopyDataBytes(block, atOffset: 0, dataLength: length, destination: $0.baseAddress!) }) == noErr else { fail("无法读取编码数据") }
    var offset = 0
    while offset + 4 <= avcc.count {
        let size = (0..<4).reduce(0) { ($0 << 8) | Int(avcc[offset + $1]) }; offset += 4
        guard size > 0, size <= avcc.count - offset else { fail("编码 NAL 长度无效") }
        bytes.append(marker); bytes.append(avcc[offset..<(offset + size)]); offset += size
    }
    guard offset == avcc.count else { fail("编码数据不完整") }
    var size = UInt32(bytes.count).bigEndian
    var pts = UInt64(CMTimeGetSeconds(CMSampleBufferGetPresentationTimeStamp(sample)) * 1_000_000).bigEndian
    var packet = Data(); withUnsafeBytes(of: &size) { packet.append(contentsOf: $0) }; withUnsafeBytes(of: &pts) { packet.append(contentsOf: $0) }; packet.append(bytes)
    outputLock.lock(); defer { outputLock.unlock() }
    do { try FileHandle.standardOutput.write(contentsOf: packet) } catch { exit(0) }
}

// VideoToolbox callbacks and dispatch timers are long-lived worker threads.
// Drain Foundation bridges (notably FileHandle/Data) on every encoded frame.
private func output(_ refcon: UnsafeMutableRawPointer?, _ frame: UnsafeMutableRawPointer?, _ status: OSStatus,
                    _ flags: VTEncodeInfoFlags, _ sample: CMSampleBuffer?) {
    autoreleasepool { outputFrame(refcon, frame, status, flags, sample) }
}

private final class Encoder {
    private let lock = NSLock()
    private var session: VTCompressionSession?
    private var latest: CVPixelBuffer?
    private var dimensions = CMVideoDimensions(width: 0, height: 0)
    private var pixelFormat: OSType = 0
    private var lastFrame = 0.0
    private var lastKeyframe = 0.0
    private var timer: DispatchSourceTimer?
    private var quality: UInt64 = 0
    private var maxDimension = 1920.0
    private var bitrate = 4_000_000
    func setQuality(_ mode: UInt64) {
        lock.lock(); defer { lock.unlock() }
        guard mode <= 2 else { fail("无效的画质模式") }
        guard mode != quality else { return }
        quality = mode
        maxDimension = mode == 1 ? 3840 : mode == 2 ? 1280 : 1920
        bitrate = mode == 1 ? 24_000_000 : mode == 2 ? 1_500_000 : 8_000_000
        dimensions = CMVideoDimensions(width: 0, height: 0)
        lastFrame = 0
    }
    init() {
        let timer = DispatchSource.makeTimerSource(queue: DispatchQueue(label: "app.arcflow.harmony.refresh", autoreleaseFrequency: .workItem))
        timer.schedule(deadline: .now() + 1, repeating: .seconds(1))
        timer.setEventHandler { [weak self] in autoreleasepool { self?.encode(nil) } }; timer.resume(); self.timer = timer
    }
    func encode(_ image: CVPixelBuffer?) {
        lock.lock(); defer { lock.unlock() }
        if let image { latest = image }
        guard let latest else { return }
        let time = ProcessInfo.processInfo.systemUptime
        // A static Harmony screen may stop sending frames. Repeat its latest
        // decoded image at 1 Hz so a new viewer always gets a fresh IDR.
        guard time - lastFrame >= (image == nil ? 0.8 : (quality == 1 ? 0.016 : 0.030)) else { return }
        lastFrame = time
        let width = Int32(CVPixelBufferGetWidth(latest)), height = Int32(CVPixelBufferGetHeight(latest))
        let format = CVPixelBufferGetPixelFormatType(latest)
        if width != dimensions.width || height != dimensions.height || format != pixelFormat {
            if let session { VTCompressionSessionCompleteFrames(session, untilPresentationTimeStamp: .invalid); VTCompressionSessionInvalidate(session) }
            session = nil; dimensions = CMVideoDimensions(width: width, height: height)
            pixelFormat = format
            let scale = min(1.0, maxDimension / Double(max(width, height)))
            let targetWidth = max(2, Int32(Double(width) * scale) / 2 * 2), targetHeight = max(2, Int32(Double(height) * scale) / 2 * 2)
            let specification = [kVTVideoEncoderSpecification_EnableHardwareAcceleratedVideoEncoder: true] as CFDictionary
            let status = VTCompressionSessionCreate(allocator: kCFAllocatorDefault, width: targetWidth, height: targetHeight, codecType: kCMVideoCodecType_H264, encoderSpecification: specification, imageBufferAttributes: nil, compressedDataAllocator: nil, outputCallback: output, refcon: nil, compressionSessionOut: &session)
            guard status == noErr, let session else { fail("无法创建编码器（\(status)）") }
            // 清晰档(mode==1)编码帧率上限 60fps(实际帧率受设备端源帧率限制)
            let targetFps = quality == 1 ? 60 : 30
            let properties: [CFString: Any] = [kVTCompressionPropertyKey_RealTime: true, kVTCompressionPropertyKey_AllowFrameReordering: false, kVTCompressionPropertyKey_ProfileLevel: kVTProfileLevel_H264_High_AutoLevel, kVTCompressionPropertyKey_AverageBitRate: bitrate, kVTCompressionPropertyKey_ExpectedFrameRate: targetFps, kVTCompressionPropertyKey_MaxKeyFrameInterval: targetFps, kVTCompressionPropertyKey_MaxKeyFrameIntervalDuration: 1]
            guard VTSessionSetProperties(session, propertyDictionary: properties as CFDictionary) == noErr else { fail("编码器配置失败") }
            VTCompressionSessionPrepareToEncodeFrames(session)
            lastKeyframe = 0
        }
        guard let session else { return }
        let force = time - lastKeyframe >= 0.9
        if force { lastKeyframe = time }
        let status = VTCompressionSessionEncodeFrame(session, imageBuffer: latest, presentationTimeStamp: CMTime(value: Int64(time * 1_000_000), timescale: 1_000_000), duration: .invalid, frameProperties: force ? [kVTEncodeFrameOptionKey_ForceKeyFrame: true] as CFDictionary : nil, sourceFrameRefcon: nil, infoFlagsOut: nil)
        guard status == noErr else { fail("无法编码画面（\(status)）") }
    }
    func bootstrap(_ jpeg: Data, scale: UInt64) {
        lock.lock()
        let missing = latest == nil
        lock.unlock()
        guard missing, (1...3).contains(scale), let image = CIImage(data: jpeg),
              (2...8192).contains(image.extent.width), (2...8192).contains(image.extent.height) else { return }
        let width = max(2, Int(image.extent.width) / Int(scale) / 2 * 2)
        let height = max(2, Int(image.extent.height) / Int(scale) / 2 * 2)
        var pixels: CVPixelBuffer?
        let attributes = [kCVPixelBufferIOSurfacePropertiesKey: [:]] as CFDictionary
        guard CVPixelBufferCreate(kCFAllocatorDefault, width, height, kCVPixelFormatType_32BGRA, attributes, &pixels) == kCVReturnSuccess,
              let pixels else { return }
        let source = image.transformed(by: CGAffineTransform(translationX: -image.extent.minX, y: -image.extent.minY))
        let scaled = source.transformed(by: CGAffineTransform(scaleX: CGFloat(width) / image.extent.width, y: CGFloat(height) / image.extent.height))
        let bounds = CGRect(x: 0, y: 0, width: width, height: height)
        CIContext(options: [.cacheIntermediates: false]).render(scaled, to: pixels, bounds: bounds, colorSpace: CGColorSpaceCreateDeviceRGB())
        encode(pixels)
    }
    func snapshot(_ id: UInt64) {
        lock.lock(); defer { lock.unlock() }
        guard let latest, CommandLine.arguments.count == 3 else { return }
        let image = CIImage(cvPixelBuffer: latest)
        let context = CIContext(options: [.cacheIntermediates: false])
        guard let data = context.jpegRepresentation(of: image, colorSpace: CGColorSpaceCreateDeviceRGB(), options: [:]) else { return }
        let directory = URL(fileURLWithPath: CommandLine.arguments[2], isDirectory: true)
        do { try data.write(to: directory.appendingPathComponent("snapshot-\(id).jpeg"), options: .atomic) }
        catch { fail("无法保存观察画面") }
    }
    func finish() {
        timer?.cancel(); lock.lock(); defer { lock.unlock() }
        if let session { VTCompressionSessionCompleteFrames(session, untilPresentationTimeStamp: .invalid); VTCompressionSessionInvalidate(session) }
        session = nil; latest = nil
    }
}

private let encoder = Encoder()
private func decoded(_ refcon: UnsafeMutableRawPointer?, _ source: UnsafeMutableRawPointer?, _ status: OSStatus,
                     _ flags: VTDecodeInfoFlags, _ image: CVImageBuffer?, _ pts: CMTime, _ duration: CMTime) {
    guard status == noErr else { fail("无法解码 鸿蒙 画面（\(status)）") }
    autoreleasepool { if let image { encoder.encode(image) } }
}
private func nalUnits(_ data: Data) -> [Data] {
    let bytes = [UInt8](data); var starts: [(Int, Int)] = []; var i = 0
    while i + 3 < bytes.count {
        if bytes[i] == 0 && bytes[i+1] == 0 {
            if bytes[i+2] == 1 { starts.append((i, i+3)); i += 3; continue }
            if bytes[i+2] == 0 && bytes[i+3] == 1 { starts.append((i, i+4)); i += 4; continue }
        }
        i += 1
    }
    return starts.enumerated().compactMap { index, start in
        let end = index + 1 < starts.count ? starts[index+1].0 : bytes.count
        return end > start.1 ? Data(bytes[start.1..<end]) : nil
    }
}
private func readExactly(_ size: Int) -> Data? {
    var data = Data()
    while data.count < size {
        guard let part = try? FileHandle.standardInput.read(upToCount: size - data.count), !part.isEmpty else {
            if data.isEmpty { return nil }; fail("视频管道数据不完整")
        }
        data.append(part)
    }
    return data
}
private var sps = Data(), pps = Data()
private var format: CMVideoFormatDescription?
private var decoder: VTDecompressionSession?
private var index: Int64 = 0
signal(SIGPIPE, SIG_IGN)
encoder.setQuality(CommandLine.arguments.dropFirst().first.flatMap(UInt64.init) ?? 0)
while autoreleasepool(invoking: { () -> Bool in
    guard let header = readExactly(12) else { return false }
    let kind = (0..<4).reduce(0) { ($0 << 8) | Int(header[$1]) }
    let timeOrMode = (4..<12).reduce(UInt64(0)) { ($0 << 8) | UInt64(header[$1]) }
    if kind & 0x80000000 != 0 {
        let length = kind & 0x7fffffff
        guard length > 0, length <= 4 * 1024 * 1024, let jpeg = readExactly(length) else { fail("鸿蒙首帧数据无效") }
        encoder.bootstrap(jpeg, scale: timeOrMode)
        return true
    }
    let length = kind
    if length == 0 {
        encoder.snapshot(timeOrMode)
        return true
    }
    guard length > 0, length <= 16 * 1024 * 1024, let packet = readExactly(length) else { fail("输入帧大小无效或管道中断") }
    let nals = nalUnits(packet); var changed = false; var avcc = Data(); var hasPicture = false
    for nal in nals {
        let kind = nal[0] & 31
        if kind == 7 { changed = changed || nal != sps; sps = nal; continue }
        if kind == 8 { changed = changed || nal != pps; pps = nal; continue }
        if kind == 1 || kind == 5 { hasPicture = true }
        var size = UInt32(nal.count).bigEndian; withUnsafeBytes(of: &size) { avcc.append(contentsOf: $0) }; avcc.append(nal)
    }
    if changed && !sps.isEmpty && !pps.isEmpty {
        if let decoder { VTDecompressionSessionWaitForAsynchronousFrames(decoder); VTDecompressionSessionInvalidate(decoder) }; decoder = nil
        let status = sps.withUnsafeBytes { sp in pps.withUnsafeBytes { pp in
            let pointers = [sp.bindMemory(to: UInt8.self).baseAddress!, pp.bindMemory(to: UInt8.self).baseAddress!]
            let sizes = [sps.count, pps.count]
            return pointers.withUnsafeBufferPointer { pointers in sizes.withUnsafeBufferPointer { sizes in
                CMVideoFormatDescriptionCreateFromH264ParameterSets(allocator: kCFAllocatorDefault, parameterSetCount: 2, parameterSetPointers: pointers.baseAddress!, parameterSetSizes: sizes.baseAddress!, nalUnitHeaderLength: 4, formatDescriptionOut: &format)
            } }
        } }
        guard status == noErr, let format else { fail("无法读取 鸿蒙 视频参数（\(status)）") }
        let dimensions = CMVideoFormatDescriptionGetDimensions(format)
        guard dimensions.width > 0, dimensions.height > 0, dimensions.width <= 4096, dimensions.height <= 4096 else { fail("视频分辨率超出范围") }
        var callback = VTDecompressionOutputCallbackRecord(decompressionOutputCallback: decoded, decompressionOutputRefCon: nil)
        let specification = [kVTVideoDecoderSpecification_EnableHardwareAcceleratedVideoDecoder: true] as CFDictionary
        let attributes = [kCVPixelBufferPixelFormatTypeKey: kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange] as CFDictionary
        let result = VTDecompressionSessionCreate(allocator: kCFAllocatorDefault, formatDescription: format, decoderSpecification: specification, imageBufferAttributes: attributes, outputCallback: &callback, decompressionSessionOut: &decoder)
        guard result == noErr else { fail("无法创建 鸿蒙 解码器（\(result)）") }
        FileHandle.standardError.write(Data("Harmony video bridge ready: \(dimensions.width)x\(dimensions.height)\n".utf8))
    }
    guard hasPicture, !avcc.isEmpty, let decoder, let format else { return true }
    var block: CMBlockBuffer?
    guard CMBlockBufferCreateWithMemoryBlock(allocator: kCFAllocatorDefault, memoryBlock: nil, blockLength: avcc.count, blockAllocator: kCFAllocatorDefault, customBlockSource: nil, offsetToData: 0, dataLength: avcc.count, flags: 0, blockBufferOut: &block) == noErr, let block else { fail("无法分配视频缓冲") }
    guard avcc.withUnsafeBytes({ CMBlockBufferReplaceDataBytes(with: $0.baseAddress!, blockBuffer: block, offsetIntoDestination: 0, dataLength: avcc.count) }) == noErr else { fail("无法复制视频数据") }
    var sample: CMSampleBuffer?; var size = avcc.count
    var timing = CMSampleTimingInfo(duration: CMTime(value: 1, timescale: 30), presentationTimeStamp: CMTime(value: index, timescale: 30), decodeTimeStamp: .invalid); index += 1
    guard CMSampleBufferCreateReady(allocator: kCFAllocatorDefault, dataBuffer: block, formatDescription: format, sampleCount: 1, sampleTimingEntryCount: 1, sampleTimingArray: &timing, sampleSizeEntryCount: 1, sampleSizeArray: &size, sampleBufferOut: &sample) == noErr, let sample else { fail("无法创建视频采样") }
    let status = VTDecompressionSessionDecodeFrame(decoder, sampleBuffer: sample, flags: [], frameRefcon: nil, infoFlagsOut: nil)
    guard status == noErr else { fail("视频解码失败（\(status)）") }
    VTDecompressionSessionWaitForAsynchronousFrames(decoder)
    return true
}) {}
if let decoder { VTDecompressionSessionFinishDelayedFrames(decoder); VTDecompressionSessionWaitForAsynchronousFrames(decoder); VTDecompressionSessionInvalidate(decoder) }
encoder.finish()
