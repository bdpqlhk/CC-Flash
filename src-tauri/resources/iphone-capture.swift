import Foundation
import AVFoundation
import CoreMediaIO
import VideoToolbox
import IOKit
import Darwin

let stdoutLock = NSLock()
let stderrLock = NSLock()
var activeScreenEncoder: ScreenEncoder?
var stopSignalSources: [DispatchSourceSignal] = []

func diagnostic(_ message: String) {
    stderrLock.lock()
    defer { stderrLock.unlock() }
    FileHandle.standardError.write(Data((message + "\n").utf8))
}

func event(_ values: [String: Any]) {
    guard let data = try? JSONSerialization.data(withJSONObject: values) else { return }
    stderrLock.lock()
    defer { stderrLock.unlock() }
    FileHandle.standardError.write(data + Data([10]))
}

func captureError(_ message: String, code: Int = 1) -> NSError {
    NSError(domain: "CCFlashIPhoneCapture", code: code, userInfo: [NSLocalizedDescriptionKey: message])
}

if #available(macOS 14.0, *) {
} else {
    event(["event": "captureError", "error": "iPhone 投屏需要 macOS 14 或更高版本"])
    diagnostic("iPhone 投屏需要 macOS 14 或更高版本")
    exit(78)
}

func normalized(_ value: String) -> String {
    value.replacingOccurrences(of: "-", with: "").lowercased()
}

func sameDevice(_ left: String, _ right: String) -> Bool {
    normalized(left) == normalized(right)
}

struct MobileDeviceFacts {
    var name: String?
    var model: String?
    var systemVersion: String?
}

private struct MobileDeviceAPI {
    let createDeviceList: @convention(c) () -> Unmanaged<CFArray>?
    let copyIdentifier: @convention(c) (UnsafeRawPointer) -> Unmanaged<CFString>?
    let connect: @convention(c) (UnsafeRawPointer) -> Int32
    let isPaired: @convention(c) (UnsafeRawPointer) -> Int32
    let startSession: @convention(c) (UnsafeRawPointer) -> Int32
    let stopSession: @convention(c) (UnsafeRawPointer) -> Int32
    let disconnect: @convention(c) (UnsafeRawPointer) -> Int32
    let copyValue: @convention(c) (UnsafeRawPointer, CFString?, CFString?) -> Unmanaged<CFTypeRef>?

    static func load() -> MobileDeviceAPI? {
        let framework = "/System/Library/PrivateFrameworks/MobileDevice.framework/Versions/A/MobileDevice"
        guard let handle = dlopen(framework, RTLD_LAZY) else { return nil }
        func symbol<T>(_ name: String, as type: T.Type) -> T? {
            guard let pointer = dlsym(handle, name) else { return nil }
            return unsafeBitCast(pointer, to: T.self)
        }
        guard
            let createDeviceList = symbol("AMDCreateDeviceList", as: (@convention(c) () -> Unmanaged<CFArray>?).self),
            let copyIdentifier = symbol("AMDeviceCopyDeviceIdentifier", as: (@convention(c) (UnsafeRawPointer) -> Unmanaged<CFString>?).self),
            let connect = symbol("AMDeviceConnect", as: (@convention(c) (UnsafeRawPointer) -> Int32).self),
            let isPaired = symbol("AMDeviceIsPaired", as: (@convention(c) (UnsafeRawPointer) -> Int32).self),
            let startSession = symbol("AMDeviceStartSession", as: (@convention(c) (UnsafeRawPointer) -> Int32).self),
            let stopSession = symbol("AMDeviceStopSession", as: (@convention(c) (UnsafeRawPointer) -> Int32).self),
            let disconnect = symbol("AMDeviceDisconnect", as: (@convention(c) (UnsafeRawPointer) -> Int32).self),
            let copyValue = symbol("AMDeviceCopyValue", as: (@convention(c) (UnsafeRawPointer, CFString?, CFString?) -> Unmanaged<CFTypeRef>?).self)
        else {
            return nil
        }
        return Self(
            createDeviceList: createDeviceList,
            copyIdentifier: copyIdentifier,
            connect: connect,
            isPaired: isPaired,
            startSession: startSession,
            stopSession: stopSession,
            disconnect: disconnect,
            copyValue: copyValue
        )
    }
}

private func cleanDeviceMetadata(_ value: String?) -> String? {
    guard let value else { return nil }
    let filtered = value.filter { character in
        !character.unicodeScalars.contains { scalar in
            scalar.value < 0x20 || (0x7f...0x9f).contains(scalar.value)
        }
    }
    let cleaned = String(
        filtered
            .split(whereSeparator: { $0.isWhitespace })
            .joined(separator: " ")
            .prefix(120)
    )
    return cleaned.isEmpty ? nil : cleaned
}

private func mobileDeviceFacts(for serial: String) -> MobileDeviceFacts? {
    guard let api = MobileDeviceAPI.load(),
          let devices = api.createDeviceList()?.takeRetainedValue() else {
        return nil
    }
    let count = min(CFArrayGetCount(devices), 32)
    for index in 0..<count {
        guard let raw = CFArrayGetValueAtIndex(devices, index) else { continue }
        let device = UnsafeRawPointer(raw)
        guard let identifier = api.copyIdentifier(device)?.takeRetainedValue() as String?,
              sameDevice(identifier, serial) else {
            continue
        }
        guard api.connect(device) == 0 else { continue }
        defer { _ = api.disconnect(device) }
        if api.isPaired(device) != 0 && api.startSession(device) == 0 {
            do { defer { _ = api.stopSession(device) } }
        }
        func value(_ key: String) -> String? {
            guard let raw = api.copyValue(device, nil, key as CFString)?.takeRetainedValue(),
                  CFGetTypeID(raw) == CFStringGetTypeID() else {
                return nil
            }
            return cleanDeviceMetadata(raw as? String)
        }
        let facts = MobileDeviceFacts(
            name: value("DeviceName"),
            model: value("ProductType"),
            systemVersion: value("ProductVersion")
        )
        if facts.name != nil || facts.model != nil || facts.systemVersion != nil {
            return facts
        }
    }
    return nil
}

func screenDiscovery() -> AVCaptureDevice.DiscoverySession {
    var address = CMIOObjectPropertyAddress(
        mSelector: CMIOObjectPropertySelector(kCMIOHardwarePropertyAllowScreenCaptureDevices),
        mScope: CMIOObjectPropertyScope(kCMIOObjectPropertyScopeGlobal),
        mElement: CMIOObjectPropertyElement(kCMIOObjectPropertyElementMain))
    var enabled: UInt32 = 1
    _ = CMIOObjectSetPropertyData(
        CMIOObjectID(kCMIOObjectSystemObject),
        &address,
        0,
        nil,
        UInt32(MemoryLayout<UInt32>.size),
        &enabled)
    let deviceTypes: [AVCaptureDevice.DeviceType]
    if #available(macOS 14.0, *) {
        deviceTypes = [.external]
    } else {
        deviceTypes = []
    }
    return AVCaptureDevice.DiscoverySession(deviceTypes: deviceTypes, mediaType: .muxed, position: .unspecified)
}

func waitForDevices(
    _ discovery: AVCaptureDevice.DiscoverySession,
    id: String? = nil,
    timeout: TimeInterval = 5
) -> [AVCaptureDevice] {
    let deadline = Date().addingTimeInterval(timeout)
    repeat {
        let devices = discovery.devices
        if id.map({ wanted in devices.contains { sameDevice($0.uniqueID, wanted) } }) ?? !devices.isEmpty {
            return devices
        }
        RunLoop.current.run(until: Date().addingTimeInterval(0.1))
    } while Date() < deadline
    return discovery.devices
}

func waitForDevice(id: String, timeout: TimeInterval = 20) -> AVCaptureDevice? {
    let deadline = Date().addingTimeInterval(timeout)
    repeat {
        // Recreate the session on every retry. Continuity Camera can keep a
        // stale device list after a reconnect or trust prompt.
        let discovery = screenDiscovery()
        if let device = discovery.devices.first(where: { sameDevice($0.uniqueID, id) }) {
            return device
        }
        RunLoop.current.run(until: Date().addingTimeInterval(0.15))
    } while Date() < deadline
    return nil
}

struct CaptureTransportWatch {
    let identity: UInt64
    var missingSamples = 0

    mutating func ended(_ current: UInt64?) -> Bool {
        if let current {
            missingSamples = 0
            return current != identity
        }
        missingSamples += 1
        return missingSamples >= 3
    }
}

func screenTransportIdentity(_ serial: String) -> UInt64? {
    var iterator: io_iterator_t = 0
    let mainPort: mach_port_t
    if #available(macOS 12.0, *) {
        mainPort = kIOMainPortDefault
    } else {
        mainPort = kIOMasterPortDefault
    }
    guard IOServiceGetMatchingServices(
        mainPort,
        IOServiceMatching("IOUSBHostInterface"),
        &iterator
    ) == KERN_SUCCESS else { return nil }
    defer { IOObjectRelease(iterator) }
    let wanted = normalized(serial)
    while case let service = IOIteratorNext(iterator), service != 0 {
        defer { IOObjectRelease(service) }
        func property(_ key: String) -> Any? {
            IORegistryEntryCreateCFProperty(
                service,
                key as CFString,
                kCFAllocatorDefault,
                0
            )?.takeRetainedValue()
        }
        let found = normalized(property("USB Serial Number") as? String ?? "")
        if found == wanted,
           (property("idVendor") as? NSNumber)?.intValue == 0x05ac,
           (property("bInterfaceClass") as? NSNumber)?.intValue == 0xff,
           (property("bInterfaceSubClass") as? NSNumber)?.intValue == 42,
           (property("bInterfaceProtocol") as? NSNumber)?.intValue == 0xff {
            var identity: UInt64 = 0
            if IORegistryEntryGetRegistryEntryID(service, &identity) == KERN_SUCCESS {
                return identity
            }
        }
    }
    return nil
}

func writeGeometry(width: Int32, height: Int32) {
    var packet = Data()
    var zero: UInt32 = 0
    var w = UInt32(width).bigEndian
    var h = UInt32(height).bigEndian
    withUnsafeBytes(of: &zero) { packet.append(contentsOf: $0) }
    withUnsafeBytes(of: &w) { packet.append(contentsOf: $0) }
    withUnsafeBytes(of: &h) { packet.append(contentsOf: $0) }
    stdoutLock.lock()
    defer { stdoutLock.unlock() }
    do { try FileHandle.standardOutput.write(contentsOf: packet) }
    catch { exit(1) }
}

func encodedFrame(
    _ refcon: UnsafeMutableRawPointer?,
    _ frameRefcon: UnsafeMutableRawPointer?,
    _ status: OSStatus,
    _ flags: VTEncodeInfoFlags,
    _ sample: CMSampleBuffer?
) {
    guard status == noErr else {
        event(["event": "captureError", "error": "iPhone 视频编码回调失败（\(status)）"])
        exit(1)
    }
    guard let sample, CMSampleBufferDataIsReady(sample),
          let block = CMSampleBufferGetDataBuffer(sample),
          let format = CMSampleBufferGetFormatDescription(sample) else { return }
    let attachments = CMSampleBufferGetSampleAttachmentsArray(sample, createIfNecessary: false) as? [[CFString: Any]]
    let keyframe = attachments?.first?[kCMSampleAttachmentKey_NotSync] as? Bool != true
    var bytes = Data()
    let marker = Data([0, 0, 0, 1])
    if keyframe {
        for index in 0..<2 {
            var pointer: UnsafePointer<UInt8>?
            var size = 0
            let result = CMVideoFormatDescriptionGetH264ParameterSetAtIndex(
                format,
                parameterSetIndex: index,
                parameterSetPointerOut: &pointer,
                parameterSetSizeOut: &size,
                parameterSetCountOut: nil,
                nalUnitHeaderLengthOut: nil)
            if result == noErr, let pointer {
                bytes.append(marker)
                bytes.append(pointer, count: size)
            }
        }
    }
    let length = CMBlockBufferGetDataLength(block)
    guard length > 0, length < 16 * 1024 * 1024 else { return }
    var avcc = Data(count: length)
    guard avcc.withUnsafeMutableBytes({
        CMBlockBufferCopyDataBytes(block, atOffset: 0, dataLength: length, destination: $0.baseAddress!)
    }) == noErr else { return }
    var offset = 0
    while offset + 4 <= avcc.count {
        let size = (0..<4).reduce(0) { ($0 << 8) | Int(avcc[offset + $1]) }
        offset += 4
        guard size > 0, size <= avcc.count - offset else { return }
        bytes.append(marker)
        bytes.append(avcc[offset..<(offset + size)])
        offset += size
    }
    guard offset == avcc.count, !bytes.isEmpty else { return }
    let seconds = CMTimeGetSeconds(CMSampleBufferGetPresentationTimeStamp(sample))
    guard seconds.isFinite, seconds >= 0 else { return }
    var packet = Data()
    var size = UInt32(bytes.count).bigEndian
    var pts = UInt64(seconds * 1_000_000).bigEndian
    withUnsafeBytes(of: &size) { packet.append(contentsOf: $0) }
    withUnsafeBytes(of: &pts) { packet.append(contentsOf: $0) }
    packet.append(bytes)
    stdoutLock.lock()
    defer { stdoutLock.unlock() }
    do { try FileHandle.standardOutput.write(contentsOf: packet) }
    catch { exit(1) }
}

final class ScreenEncoder: NSObject, AVCaptureVideoDataOutputSampleBufferDelegate {
    let capture = AVCaptureSession()
    let queue = DispatchQueue(label: "ccflash.iphone.capture")
    let videoOutput = AVCaptureVideoDataOutput()
    var encoder: VTCompressionSession?
    var dimensions: CMVideoDimensions?
    let maxDimension: Int32
    let bitrate: Int
    let fps: Int
    let serial: String
    var lastTimestamp: Double = -1
    var firstFrameReceived = false
    var stopping = false
    let stateLock = NSLock()
    var observers: [NSObjectProtocol] = []
    var transportMonitor: DispatchSourceTimer?

    init(device: AVCaptureDevice, serial: String, maxDimension: Int32, bitrate: Int, fps: Int) throws {
        self.serial = serial
        self.maxDimension = maxDimension
        self.bitrate = bitrate
        self.fps = fps
        super.init()
        // 主动选最高分辨率 format(USB 采集设备默认 activeFormat 未必是最高档, 高分屏"清晰"档必须显式选)
        selectHighestResolutionFormat(on: device)
        let input = try AVCaptureDeviceInput(device: device)
        capture.beginConfiguration()
        guard capture.canAddInput(input) else { throw captureError("无法打开 iPhone 画面，请检查设备信任与采集权限") }
        capture.addInput(input)
        videoOutput.alwaysDiscardsLateVideoFrames = true
        videoOutput.setSampleBufferDelegate(self, queue: queue)
        guard capture.canAddOutput(videoOutput) else { throw captureError("无法创建 iPhone 画面输出") }
        capture.addOutput(videoOutput)
        configureVideoOutput()
        capture.commitConfiguration()
        installCaptureObservers()
    }

    deinit {
        let center = NotificationCenter.default
        for observer in observers {
            center.removeObserver(observer)
        }
    }

    /// 在设备支持的 format 中选视频分辨率最高的一个(失败则保持系统默认, 不阻断会话启动)
    private func selectHighestResolutionFormat(on device: AVCaptureDevice) {
        var best: AVCaptureDevice.Format?
        var bestPixels: Int32 = 0
        for format in device.formats {
            let dims = CMVideoFormatDescriptionGetDimensions(format.formatDescription)
            guard dims.width > 0, dims.height > 0 else { continue }
            // 仅考虑支持 30fps 档的候选
            let ok = format.videoSupportedFrameRateRanges.contains { range in
                range.minFrameRate <= 30 && 30 <= range.maxFrameRate
            }
            guard ok else { continue }
            let pixels = dims.width * dims.height
            if pixels > bestPixels {
                bestPixels = pixels
                best = format
            }
        }
        guard let best else { return }
        let current = CMVideoFormatDescriptionGetDimensions(device.activeFormat.formatDescription)
        let chosen = CMVideoFormatDescriptionGetDimensions(best.formatDescription)
        guard chosen.width * chosen.height > current.width * current.height else {
            diagnostic("iPhone 采集保持默认 format：\(current.width)x\(current.height)")
            return
        }
        do {
            try device.lockForConfiguration()
            device.activeFormat = best
            device.unlockForConfiguration()
            diagnostic("iPhone 采集已选最高分辨率 format：\(chosen.width)x\(chosen.height)")
        } catch {
            diagnostic("iPhone 采集 format 切换失败，保持默认：\(error.localizedDescription)")
        }
    }

    private func configureVideoOutput() {
        let available = videoOutput.availableVideoPixelFormatTypes
        let preferred = [
            kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
            kCVPixelFormatType_420YpCbCr8BiPlanarFullRange,
            kCVPixelFormatType_32BGRA,
            kCVPixelFormatType_32ARGB
        ]
        let selected = preferred.first(where: available.contains) ?? available.first
        if let selected {
            videoOutput.videoSettings = [
                kCVPixelBufferPixelFormatTypeKey as String: selected
            ]
            diagnostic("iPhone 采集像素格式：\(fourCC(selected))")
        } else {
            diagnostic("iPhone 未公布像素格式，使用系统默认格式")
        }
        if let connection = videoOutput.connection(with: .video) {
            connection.isEnabled = true
            diagnostic("iPhone 采集连接已启用")
        }
    }

    private func fourCC(_ value: OSType) -> String {
        let bytes = [
            UInt8((value >> 24) & 0xff),
            UInt8((value >> 16) & 0xff),
            UInt8((value >> 8) & 0xff),
            UInt8(value & 0xff)
        ]
        return String(bytes: bytes, encoding: .ascii) ?? String(value)
    }

    private func installCaptureObservers() {
        let center = NotificationCenter.default
        observers.append(center.addObserver(
            forName: AVCaptureSession.runtimeErrorNotification,
            object: capture,
            queue: nil
        ) { [weak self] notification in
            let error = notification.userInfo?[AVCaptureSessionErrorKey] as? Error
            let raw = error?.localizedDescription ?? "系统未返回具体原因"
            let stopped = raw.localizedCaseInsensitiveContains("Recording Stopped")
            event([
                "event": "captureError",
                "kind": stopped ? "capture-stopped" : "capture-runtime",
                "error": stopped
                    ? "iPhone USB 屏幕采集已停止。请等待几秒后重新连接"
                    : "iPhone 画面采集系统错误：\(raw)"
            ])
            self?.shutdownAndExit(exitCode: 1)
        })
        observers.append(center.addObserver(
            forName: AVCaptureSession.wasInterruptedNotification,
            object: capture,
            queue: nil
        ) { notification in
            diagnostic("iPhone 画面采集被系统中断：\(notification.name.rawValue)")
        })
        observers.append(center.addObserver(
            forName: AVCaptureSession.interruptionEndedNotification,
            object: capture,
            queue: nil
        ) { _ in
            diagnostic("iPhone 画面采集已从系统中断中恢复")
        })
    }

    func start() {
        queue.async { [self] in
            guard !isStopping() else { return }
            capture.startRunning()
            guard capture.isRunning else {
                event(["event": "captureError", "error": "iPhone 画面采集未能启动，请检查 USB 连接与采集权限"])
                exit(1)
            }
            for input in capture.inputs.compactMap({ $0 as? AVCaptureDeviceInput }) {
                diagnostic("iPhone 采集输入：\(input.device.localizedName)，已连接：\(input.device.isConnected)")
            }
            if let connection = videoOutput.connection(with: .video) {
                connection.isEnabled = true
                diagnostic("iPhone 视频连接：活动=\(connection.isActive)，已启用=\(connection.isEnabled)")
            } else {
                event(["event": "captureError", "error": "iPhone 画面输出未建立视频连接，请重新插拔数据线后重试"])
                exit(1)
            }
            monitorTransport()
            DispatchQueue.global(qos: .userInitiated).asyncAfter(deadline: .now() + 15) { [self] in
                stateLock.lock()
                let received = firstFrameReceived || stopping
                stateLock.unlock()
                guard !received else { return }
                event([
                    "event": "captureError",
                    "kind": "capture-timeout",
                    "error": "iPhone USB 屏幕采集接口尚未就绪。请保持手机解锁；如果刚结束投屏，请等待几秒后重试"
                ])
                shutdownAndExit(exitCode: 1)
            }
        }
    }

    func shutdownAndExit(exitCode: Int32 = 0) {
        stateLock.lock()
        if stopping {
            stateLock.unlock()
            return
        }
        stopping = true
        stateLock.unlock()
        transportMonitor?.cancel()
        diagnostic(exitCode == 0 ? "收到停止请求，正在释放 iPhone 采集资源" : "采集失败，正在释放 iPhone 采集资源")
        queue.async { [self] in
            if capture.isRunning {
                capture.stopRunning()
            }
            if let encoder {
                VTCompressionSessionCompleteFrames(encoder, untilPresentationTimeStamp: .invalid)
                VTCompressionSessionInvalidate(encoder)
                self.encoder = nil
            }
            if !capture.inputs.isEmpty || !capture.outputs.isEmpty {
                capture.beginConfiguration()
                for output in capture.outputs {
                    capture.removeOutput(output)
                }
                for input in capture.inputs {
                    capture.removeInput(input)
                }
                capture.commitConfiguration()
            }
            let center = NotificationCenter.default
            for observer in observers {
                center.removeObserver(observer)
            }
            observers.removeAll()
            DispatchQueue.main.async {
                activeScreenEncoder = nil
                exit(exitCode)
            }
        }
    }

    private func isStopping() -> Bool {
        stateLock.lock()
        defer { stateLock.unlock() }
        return stopping
    }

    private func monitorTransport() {
        DispatchQueue.global(qos: .utility).asyncAfter(deadline: .now() + 0.5) { [self] in
            guard !isStopping() else { return }
            let deadline = Date().addingTimeInterval(6)
            var identity = screenTransportIdentity(serial)
            while identity == nil, Date() < deadline {
                guard !isStopping() else { return }
                Thread.sleep(forTimeInterval: 0.05)
                identity = screenTransportIdentity(serial)
            }
            guard let identity else {
                diagnostic("尚未确认 iPhone USB 屏幕接口，继续等待首帧")
                return
            }
            diagnostic("iPhone USB 屏幕接口已确认：\(identity)")
            var watch = CaptureTransportWatch(identity: identity)
            let timer = DispatchSource.makeTimerSource(queue: DispatchQueue.global(qos: .utility))
            timer.schedule(deadline: .now() + 0.5, repeating: 0.5)
            timer.setEventHandler { [self] in
                guard !isStopping() else { return }
                if watch.ended(screenTransportIdentity(serial)) {
                    event([
                        "event": "captureError",
                        "kind": "usb-disconnected",
                        "error": "iPhone USB 连接已断开或重新建立，请重新连接后继续投屏"
                    ])
                    shutdownAndExit(exitCode: 1)
                }
            }
            transportMonitor = timer
            timer.resume()
        }
    }

    func captureOutput(
        _ output: AVCaptureOutput,
        didOutput sampleBuffer: CMSampleBuffer,
        from connection: AVCaptureConnection
    ) {
        guard !isStopping() else { return }
        guard let image = CMSampleBufferGetImageBuffer(sampleBuffer) else { return }
        stateLock.lock()
        let isFirstFrame = !firstFrameReceived
        firstFrameReceived = true
        stateLock.unlock()
        if isFirstFrame {
            diagnostic("iPhone 首帧已从采集设备输出")
            event(["event": "captureReady", "transport": "usb-screen"])
        }
        let timestamp = CMSampleBufferGetPresentationTimeStamp(sampleBuffer)
        let seconds = CMTimeGetSeconds(timestamp)
        guard seconds.isFinite, seconds - lastTimestamp >= 0.95 / Double(fps) else { return }
        lastTimestamp = seconds
        let width = Int32(CVPixelBufferGetWidth(image))
        let height = Int32(CVPixelBufferGetHeight(image))
        if dimensions?.width != width || dimensions?.height != height {
            if let encoder {
                VTCompressionSessionCompleteFrames(encoder, untilPresentationTimeStamp: .invalid)
                VTCompressionSessionInvalidate(encoder)
            }
            encoder = nil
            dimensions = CMVideoDimensions(width: width, height: height)
            let scale = min(1.0, Double(maxDimension) / Double(max(width, height)))
            let targetWidth = max(2, Int32(Double(width) * scale) / 2 * 2)
            let targetHeight = max(2, Int32(Double(height) * scale) / 2 * 2)
            let specification = [
                kVTVideoEncoderSpecification_EnableHardwareAcceleratedVideoEncoder: true
            ] as CFDictionary
            // High profile: 同码率压缩效率显著优于 Baseline, 直通 WebRTC 解码兼容
            let profileLevel: CFString = kVTProfileLevel_H264_High_AutoLevel
            let status = VTCompressionSessionCreate(
                allocator: kCFAllocatorDefault,
                width: targetWidth,
                height: targetHeight,
                codecType: kCMVideoCodecType_H264,
                encoderSpecification: specification,
                imageBufferAttributes: nil,
                compressedDataAllocator: nil,
                outputCallback: encodedFrame,
                refcon: nil,
                compressionSessionOut: &encoder)
            guard status == noErr, let encoder else {
                event(["event": "captureError", "error": "iPhone 视频编码器创建失败"])
                exit(1)
            }
            let properties: [CFString: Any] = [
                kVTCompressionPropertyKey_RealTime: true,
                kVTCompressionPropertyKey_AllowFrameReordering: false,
                kVTCompressionPropertyKey_ProfileLevel: profileLevel,
                kVTCompressionPropertyKey_AverageBitRate: bitrate,
                kVTCompressionPropertyKey_ExpectedFrameRate: fps,
                kVTCompressionPropertyKey_MaxKeyFrameIntervalDuration: 1,
                kVTCompressionPropertyKey_MaxKeyFrameInterval: fps
            ]
            guard VTSessionSetProperties(encoder, propertyDictionary: properties as CFDictionary) == noErr else {
                event(["event": "captureError", "error": "iPhone 视频编码参数无效"])
                exit(1)
            }
            VTCompressionSessionPrepareToEncodeFrames(encoder)
            writeGeometry(width: targetWidth, height: targetHeight)
        }
        guard let encoder else { return }
        let status = VTCompressionSessionEncodeFrame(
            encoder,
            imageBuffer: image,
            presentationTimeStamp: timestamp,
            duration: CMTime(value: 1, timescale: Int32(fps)),
            frameProperties: nil,
            sourceFrameRefcon: nil,
            infoFlagsOut: nil)
        guard status == noErr else {
            event(["event": "captureError", "error": "iPhone 视频编码失败（\(status)）"])
            exit(1)
        }
    }
}

func installStopSignalSources() {
    for signalNumber in [SIGTERM, SIGINT] {
        signal(signalNumber, SIG_IGN)
        let source = DispatchSource.makeSignalSource(signal: signalNumber, queue: .main)
        source.setEventHandler {
            if let encoder = activeScreenEncoder {
                encoder.shutdownAndExit(exitCode: 0)
            } else {
                exit(0)
            }
        }
        source.resume()
        stopSignalSources.append(source)
    }
}

installStopSignalSources()

let arguments = CommandLine.arguments
if arguments.count == 2 && arguments[1] == "--list" {
    let discovery = screenDiscovery()
    let devices = waitForDevices(discovery, timeout: 1.5)
    let list = devices.map {
        var item = ["id": $0.uniqueID, "name": $0.localizedName, "model": $0.modelID]
        if let facts = mobileDeviceFacts(for: $0.uniqueID) {
            if let name = facts.name { item["name"] = name }
            if let model = facts.model { item["model"] = model }
            if let version = facts.systemVersion { item["systemVersion"] = version }
        }
        return item
    }
    do {
        let data = try JSONSerialization.data(withJSONObject: list)
        try FileHandle.standardOutput.write(contentsOf: data)
        exit(0)
    } catch { exit(1) }
}

guard arguments.count == 3 || arguments.count == 4,
      arguments[1] == "--capture",
      !arguments[2].isEmpty,
      arguments.count == 3 || ["balanced", "high", "speed"].contains(arguments[3]) else {
    diagnostic("用法：iphone-capture --list | --capture <device-id> [balanced|high|speed]")
    exit(2)
}

do {
    let access = AVCaptureDevice.authorizationStatus(for: .video)
    if access == .notDetermined {
        let semaphore = DispatchSemaphore(value: 0)
        AVCaptureDevice.requestAccess(for: .video) { _ in semaphore.signal() }
        let deadline = Date().addingTimeInterval(60)
        var completed = false
        while Date() < deadline {
            if semaphore.wait(timeout: .now() + 0.05) == .success {
                completed = true
                break
            }
            // TCC may need the main run loop to deliver the authorization UI.
            RunLoop.current.run(until: Date().addingTimeInterval(0.05))
        }
        if !completed {
            throw captureError("等待 iPhone 画面采集授权超时", code: 77)
        }
    }
    guard AVCaptureDevice.authorizationStatus(for: .video) == .authorized else {
        throw captureError("未获得相机权限，无法读取 iPhone 屏幕", code: 77)
    }
    guard let device = waitForDevice(id: arguments[2]) else {
        if screenTransportIdentity(arguments[2]) == nil {
            throw captureError("iPhone USB 屏幕采集接口尚未恢复。请保持数据线连接，等待几秒后重试")
        }
        throw captureError("未找到可用的 iPhone 屏幕采集设备。请解锁并确认信任此电脑，关闭其他正在读取画面的程序后重试")
    }
    let mode = arguments.count == 4 ? arguments[3] : "balanced"
    let maxDimension: Int32
    let bitrate: Int
    switch mode {
    case "high": maxDimension = 3840; bitrate = 24_000_000
    case "balanced": maxDimension = 1920; bitrate = 8_000_000
    case "speed": maxDimension = 1280; bitrate = 1_500_000
    default: throw captureError("无效的画质模式")
    }
    // 清晰档 60fps(采集 format 不支持时由系统自动落在最近支持档)
    let fps: Int = arguments[3] == "high" ? 60 : 30
    let encoder = try ScreenEncoder(
        device: device,
        serial: arguments[2],
        maxDimension: maxDimension,
        bitrate: bitrate,
        fps: fps)
    activeScreenEncoder = encoder
    encoder.start()
    // 优雅退出: 宿主停止会话走 SIGTERM(Ctrl+C 为 SIGINT) —— 若无处理则进程直死,
    // AVCaptureSession/VTCompressionSession 未释放会泄漏 CoreMediaIO 设备会话,
    // 设备从系统枚举消失, 下次启动报「接口尚未恢复」(实锤复现过的脏状态)
    var signalSources: [DispatchSourceSignal] = []
    for sig in [SIGTERM, SIGINT] {
        signal(sig, SIG_IGN)
        let source = DispatchSource.makeSignalSource(signal: sig, queue: .main)
        source.setEventHandler { encoder.shutdownAndExit() }
        source.resume()
        signalSources.append(source)
    }
    RunLoop.main.run()
} catch {
    event(["event": "captureError", "error": error.localizedDescription])
    diagnostic(error.localizedDescription)
    exit(Int32((error as NSError).code == 77 ? 77 : 1))
}
