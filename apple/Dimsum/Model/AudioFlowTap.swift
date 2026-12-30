import AVFoundation
import MediaToolbox
import os

/// Counters the audio thread fills in and the main thread reads. The audio thread only ever
/// *tries* the lock (a missed callback costs nothing), so it never blocks and never allocates.
final class AudioTapContext {
    struct Counters {
        var frames: UInt64 = 0
        var samples: UInt64 = 0
        var sumSquares: Double = 0
        var lastFrameNs: UInt64 = 0
        var callbacks: UInt64 = 0
    }

    struct Format {
        var sampleRate: Double = 0
        var channels: UInt32 = 0
        var isFloat = true
        var bitsPerChannel: UInt32 = 32
        var prepared = false
    }

    let lock = UnsafeMutablePointer<os_unfair_lock>.allocate(capacity: 1)
    var counters = Counters()
    var format = Format()

    init() { lock.initialize(to: os_unfair_lock()) }
    deinit { lock.deallocate() }

    /// Main thread: a consistent copy of everything.
    func snapshot() -> (Counters, Format) {
        os_unfair_lock_lock(lock)
        defer { os_unfair_lock_unlock(lock) }
        return (counters, format)
    }
}

enum AudioFlowTap {
    /// An `AVAudioMix` that taps `track`, or nil if the tap can't be made.
    static func makeMix(for track: AVAssetTrack, context: AudioTapContext) -> AVAudioMix? {
        var callbacks = MTAudioProcessingTapCallbacks(
            version: kMTAudioProcessingTapCallbacksVersion_0,
            clientInfo: Unmanaged.passRetained(context).toOpaque(), // released in `finalize`
            init: tapInit,
            finalize: tapFinalize,
            prepare: tapPrepare,
            unprepare: nil,
            process: tapProcess
        )
        var tap: MTAudioProcessingTap?
        let status = MTAudioProcessingTapCreate(kCFAllocatorDefault, &callbacks, kMTAudioProcessingTapCreationFlag_PostEffects, &tap)
        guard status == noErr, let tap else {
            Unmanaged.passUnretained(context).release() // balance passRetained: `finalize` won't run
            return nil
        }
        let params = AVMutableAudioMixInputParameters(track: track)
        params.audioTapProcessor = tap
        let mix = AVMutableAudioMix()
        mix.inputParameters = [params]
        return mix
    }
}

// The tap callbacks are C function pointers: no captures, and `tapProcess` runs on the audio thread.

private func tapInit(_ tap: MTAudioProcessingTap, _ clientInfo: UnsafeMutableRawPointer?, _ storageOut: UnsafeMutablePointer<UnsafeMutableRawPointer?>) {
    storageOut.pointee = clientInfo
}

private func tapFinalize(_ tap: MTAudioProcessingTap) {
    Unmanaged<AudioTapContext>.fromOpaque(MTAudioProcessingTapGetStorage(tap)).release()
}

private func tapPrepare(_ tap: MTAudioProcessingTap, _ maxFrames: CMItemCount, _ format: UnsafePointer<AudioStreamBasicDescription>) {
    let ctx = Unmanaged<AudioTapContext>.fromOpaque(MTAudioProcessingTapGetStorage(tap)).takeUnretainedValue()
    let f = format.pointee
    os_unfair_lock_lock(ctx.lock)
    ctx.format = AudioTapContext.Format(
        sampleRate: f.mSampleRate,
        channels: f.mChannelsPerFrame,
        isFloat: f.mFormatFlags & kAudioFormatFlagIsFloat != 0,
        bitsPerChannel: f.mBitsPerChannel,
        prepared: true
    )
    os_unfair_lock_unlock(ctx.lock)
}

private func tapProcess(
    _ tap: MTAudioProcessingTap,
    _ numberFrames: CMItemCount,
    _ flags: MTAudioProcessingTapFlags,
    _ bufferList: UnsafeMutablePointer<AudioBufferList>,
    _ numberFramesOut: UnsafeMutablePointer<CMItemCount>,
    _ flagsOut: UnsafeMutablePointer<MTAudioProcessingTapFlags>
) {
    numberFramesOut.pointee = 0
    flagsOut.pointee = 0
    guard MTAudioProcessingTapGetSourceAudio(tap, numberFrames, bufferList, flagsOut, nil, numberFramesOut) == noErr else {
        // No source audio: hand downstream a full buffer of silence rather than garbage or nothing,
        // but only if every buffer has memory to hold it (frames with no data behind them would be worse).
        var allBacked = true
        for buffer in UnsafeMutableAudioBufferListPointer(bufferList) {
            if let data = buffer.mData { memset(data, 0, Int(buffer.mDataByteSize)) } else { allBacked = false }
        }
        numberFramesOut.pointee = allBacked ? numberFrames : 0
        flagsOut.pointee = 0
        return
    }
    let frames = numberFramesOut.pointee
    guard frames > 0 else { return }

    let ctx = Unmanaged<AudioTapContext>.fromOpaque(MTAudioProcessingTapGetStorage(tap)).takeUnretainedValue()
    let isFloat = ctx.format.isFloat // only written in `prepare`, before any processing
    let bits = ctx.format.bitsPerChannel

    var sumSquares = 0.0
    var samples: UInt64 = 0
    for buffer in UnsafeMutableAudioBufferListPointer(bufferList) {
        guard let data = buffer.mData else { continue }
        if isFloat && bits == 32 {
            let n = Int(buffer.mDataByteSize) / MemoryLayout<Float>.size
            let p = data.assumingMemoryBound(to: Float.self)
            var i = 0
            while i < n {
                let v = Double(p[i])
                sumSquares += v * v
                i += 1
            }
            samples += UInt64(n)
        } else if !isFloat && bits == 16 {
            let n = Int(buffer.mDataByteSize) / MemoryLayout<Int16>.size
            let p = data.assumingMemoryBound(to: Int16.self)
            var i = 0
            while i < n {
                let v = Double(p[i]) / 32768
                sumSquares += v * v
                i += 1
            }
            samples += UInt64(n)
        }
    }

    guard os_unfair_lock_trylock(ctx.lock) else { return }
    ctx.counters.frames += UInt64(frames)
    ctx.counters.samples += samples
    ctx.counters.sumSquares += sumSquares
    ctx.counters.lastFrameNs = clock_gettime_nsec_np(CLOCK_UPTIME_RAW)
    ctx.counters.callbacks += 1
    os_unfair_lock_unlock(ctx.lock)
}

/// Decides, from once-in-a-while samples of the tap's counters, whether audio stopped flowing
/// or went silent. Pure logic: the caller supplies the clock and the player's state.
struct AudioFlowDetector {
    struct Input {
        var nowNs: UInt64
        var counters: AudioTapContext.Counters
        var rate: Float
        var position: Double
    }

    /// RMS below this (about -80 dBFS) counts as silence.
    static let silentRMS = 1e-4
    static let stoppedAfter = 1.0
    static let silentAfter = 2.0

    private var prev: Input?
    private var playingSinceNs: UInt64?
    private var silentSinceNs: UInt64?
    private(set) var stopped = false
    private(set) var silent = false
    private(set) var framesPerSecond = 0.0
    private(set) var rms = 0.0

    /// Events (name, detail) the new sample raises, if any.
    mutating func evaluate(_ now: Input) -> [(String, String)] {
        defer { prev = now }
        guard let prev else { return [] }
        let dt = Double(now.nowNs &- prev.nowNs) / 1e9
        guard dt > 0 else { return [] }

        let dFrames = now.counters.frames &- prev.counters.frames
        let dSamples = now.counters.samples &- prev.counters.samples
        framesPerSecond = Double(dFrames) / dt
        if dSamples > 0 { rms = (max(now.counters.sumSquares - prev.counters.sumSquares, 0) / Double(dSamples)).squareRoot() }

        let advancing = now.position - prev.position > 0.25 * dt
        guard now.rate > 0, advancing else {
            // Paused, buffering or seeking: nothing to judge, and no grace carried over.
            playingSinceNs = nil
            silentSinceNs = nil
            stopped = false
            silent = false
            return []
        }
        if playingSinceNs == nil { playingSinceNs = now.nowNs }

        var events: [(String, String)] = []

        // Frames: how long since the tap last delivered any (or since we started judging).
        let reference = max(now.counters.lastFrameNs, playingSinceNs ?? now.nowNs)
        let gap = Double(now.nowNs &- reference) / 1e9
        if gap > Self.stoppedAfter, !stopped {
            stopped = true
            let sinceLast = now.counters.lastFrameNs == 0 ? "never" : String(format: "%.2fs", Double(now.nowNs &- now.counters.lastFrameNs) / 1e9)
            events.append(("audio_flow_stopped", String(format: "no_frames_for=%.2fs last_frame_ago=%@ frames_total=%llu callbacks=%llu rate=%.2f", gap, sinceLast, now.counters.frames, now.counters.callbacks, now.rate)))
        } else if stopped, dFrames > 0, gap < Self.stoppedAfter {
            stopped = false
            events.append(("audio_flow_resumed", String(format: "frames_total=%llu", now.counters.frames)))
        }

        // Level: only judged on windows that had frames.
        if dSamples > 0 {
            if rms < Self.silentRMS {
                if silentSinceNs == nil { silentSinceNs = now.nowNs }
                let quiet = Double(now.nowNs &- (silentSinceNs ?? now.nowNs)) / 1e9
                if quiet > Self.silentAfter, !silent {
                    silent = true
                    events.append(("audio_silent", String(format: "rms=%.6f silent_for=%.1fs fps=%.0f", rms, quiet, framesPerSecond)))
                }
            } else {
                if silent { events.append(("audio_silent_ended", String(format: "rms=%.4f", rms))) }
                silent = false
                silentSinceNs = nil
            }
        }
        return events
    }
}
