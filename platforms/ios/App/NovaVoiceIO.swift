import AVFoundation
import Foundation
import UIKit

// Synchronous, bounded PCM bridge. Only the ring is shared with the audio callback.
private final class VoiceRing {
    private let lock = NSLock()
    private var storage = [Int16](repeating: 0, count: 24_000)
    private var head = 0
    private var size = 0
    private var phase = 0.0
    private var previous: Float?
    private var previousRate = 0.0

    func append(_ buffer: AVAudioPCMBuffer) {
        guard let channels = buffer.floatChannelData, buffer.frameLength > 0,
              buffer.format.sampleRate.isFinite, buffer.format.sampleRate >= 8_000,
              buffer.format.channelCount > 0, lock.try() else { return }
        defer { lock.unlock() }
        let rate = buffer.format.sampleRate
        if previousRate != rate { phase = 0; previous = nil; previousRate = rate }
        let step = rate / 48_000.0
        let stride = buffer.stride
        let count = Int(buffer.format.channelCount)
        for frame in 0..<Int(buffer.frameLength) {
            var mono: Float = 0
            for channel in 0..<count { mono += channels[channel][frame * stride] }
            mono /= Float(count)
            if let last = previous {
                while phase < 1 {
                    let value = last + (mono - last) * Float(phase)
                    let clamped = value.isFinite ? min(1, max(-1, value)) : 0
                    if size == storage.count { head = (head + 1) % storage.count; size -= 1 }
                    storage[(head + size) % storage.count] = Int16(clamped * 32767)
                    size += 1
                    phase += step
                }
                phase -= 1
            }
            previous = mono
        }
    }

    func read(_ output: UnsafeMutablePointer<Int16>, _ limit: Int) -> Int {
        lock.lock()
        defer { lock.unlock() }
        let n = min(limit, size)
        for i in 0..<n { output[i] = storage[(head + i) % storage.count] }
        head = (head + n) % storage.count
        size -= n
        return n
    }
}

/// Owned on the UIKit/game main thread. The launcher microphone test and the
/// game lease never capture at the same time. A watchdog drops stale audio.
final class NovaVoiceIO {
    static let shared = NovaVoiceIO()
    private var engine: AVAudioEngine?
    private var player: AVAudioPlayerNode?
    private var microphone: NovaMicrophone?
    private var ring: VoiceRing?
    private var capturing = false
    private var requesting = false
    private var generation = 0
    private var queuedFrames = 0
    private var watchdog: Timer?
    private var used = ProcessInfo.processInfo.systemUptime
    private let format = AVAudioFormat(standardFormatWithSampleRate: 48_000, channels: 2)!

    func open(capture: Bool) -> Int32 {
        guard Thread.isMainThread, UIApplication.shared.applicationState != .background,
              !NovaVoiceTests.shared.isTesting, !NovaVoiceTests.shared.isRequesting else { return -3 }
        if capture && !NovaVoiceTests.microphoneAllowed { return -2 }
        if engine != nil && capturing == capture {
            if capture && AVAudioSession.sharedInstance().recordPermission != .granted { stop(); return -2 }
            touch()
            return 1
        }
        if engine != nil { stop() }
        if capture {
            switch AVAudioSession.sharedInstance().recordPermission {
            case .denied: return -2
            case .undetermined:
                if !requesting {
                    requesting = true
                    let ticket = generation
                    AVAudioSession.sharedInstance().requestRecordPermission { [weak self] _ in
                        DispatchQueue.main.async {
                            guard let self = self, self.generation == ticket else { return }
                            self.requesting = false
                        }
                    }
                }
                touch()
                return 0
            case .granted: break
            @unknown default: return -2
            }
        }
        guard UIApplication.shared.applicationState == .active else { return -3 }
        do {
            if capture { try NovaAudio.beginCapture(); capturing = true }
            let output = AVAudioEngine()
            let node = AVAudioPlayerNode()
            output.attach(node)
            output.connect(node, to: output.mainMixerNode, format: format)
            output.prepare()
            try output.start()
            node.play()
            engine = output
            player = node
            if capture {
                let samples = VoiceRing()
                let mic = NovaMicrophone()
                try mic.start(onPCM: { samples.append($0) }, onLevel: { _ in })
                microphone = mic
                ring = samples
            }
            touch()
            return 1
        } catch {
            stop()
            return -1
        }
    }

    func read(_ output: UnsafeMutablePointer<Int16>, _ count: Int) -> Int32 {
        guard Thread.isMainThread, capturing, NovaVoiceTests.microphoneAllowed,
              UIApplication.shared.applicationState == .active,
              let ring = ring else { return -1 }
        touch()
        return Int32(ring.read(output, count))
    }

    func write(_ input: UnsafePointer<Int16>, _ count: Int) -> Int32 {
        guard Thread.isMainThread, UIApplication.shared.applicationState == .active,
              let node = player, engine?.isRunning == true else { return -1 }
        touch()
        let frames = count / 2
        guard queuedFrames + frames <= 9_600 else { return 0 }
        guard let buffer = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: AVAudioFrameCount(frames)),
              let channels = buffer.floatChannelData else { return -1 }
        buffer.frameLength = AVAudioFrameCount(frames)
        for i in 0..<frames {
            channels[0][i] = Float(input[2 * i]) / 32768
            channels[1][i] = Float(input[2 * i + 1]) / 32768
        }
        queuedFrames += frames
        let ticket = generation
        node.scheduleBuffer(buffer, completionCallbackType: .dataPlayedBack) { [weak self] _ in
            DispatchQueue.main.async {
                guard let self = self, self.generation == ticket else { return }
                self.queuedFrames = max(0, self.queuedFrames - frames)
            }
        }
        return 1
    }

    private func touch() {
        used = ProcessInfo.processInfo.systemUptime
        if watchdog == nil {
            let timer = Timer(timeInterval: 0.5, repeats: true) { [weak self] _ in
                guard let self = self else { return }
                if ProcessInfo.processInfo.systemUptime - self.used > 3 { self.stop() }
            }
            RunLoop.main.add(timer, forMode: .common)
            watchdog = timer
        }
    }

    func stop(restoreSession: Bool = true) {
        guard Thread.isMainThread else { return }
        generation += 1
        requesting = false
        watchdog?.invalidate()
        watchdog = nil
        microphone?.stop()
        microphone = nil
        ring = nil
        player?.stop()
        engine?.stop()
        player = nil
        engine = nil
        queuedFrames = 0
        let wasCapturing = capturing
        capturing = false
        if wasCapturing && restoreSession { NovaAudio.endCapture() }
    }
}

@_cdecl("nova_ios_voice_network_allowed")
func novaIOSVoiceNetworkAllowed() -> Int32 {
    NovaVoiceTests.networkingAllowed ? 1 : 0
}
@_cdecl("nova_ios_voice_open")
func novaIOSVoiceOpen(_ capture: Int32) -> Int32 {
    NovaVoiceIO.shared.open(capture: capture != 0)
}
@_cdecl("nova_ios_voice_read")
func novaIOSVoiceRead(_ out: UnsafeMutablePointer<Int16>?, _ count: Int32) -> Int32 {
    guard let out = out, count > 0, count <= 5760 else { return -1 }
    return NovaVoiceIO.shared.read(out, Int(count))
}
@_cdecl("nova_ios_voice_write")
func novaIOSVoiceWrite(_ data: UnsafePointer<Int16>?, _ count: Int32) -> Int32 {
    guard let data = data, count > 0, count <= 11520, count % 2 == 0 else { return -1 }
    return NovaVoiceIO.shared.write(data, Int(count))
}
@_cdecl("nova_ios_voice_stop")
func novaIOSVoiceStop() {
    if Thread.isMainThread { NovaVoiceIO.shared.stop() }
    else { DispatchQueue.main.async { NovaVoiceIO.shared.stop() } }
}
