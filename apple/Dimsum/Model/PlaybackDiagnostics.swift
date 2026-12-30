#if os(tvOS)
import AVKit
import UIKit
#endif
import AVFoundation
import Foundation
import os

/// One line of the playback trace. The server logs it as `dimsum::client`.
struct DiagEvent: Encodable {
    let ts: Double
    let item: Int?
    let pos: Double?
    let event: String
    let detail: String?
}

/// Watches one AVPlayer and logs why audio might drop out: player and item state, the audio
/// session, and (for direct play) whether audio frames actually reach the output. Events go to
/// the unified log and, in batches, to the server's `POST /api/diagnostics/playback`.
@MainActor
final class PlaybackDiagnostics {
    static let batchSize = 50
    static let batchInterval: Duration = .seconds(5)
    private static let maxQueued = 200

    private let player: AVPlayer
    private let api: API?
    /// Off: no audio tap (a diagnostics toggle), so the tap can be ruled out.
    private let tapEnabled: Bool
    /// What the music player is up to, e.g. "queue=3 current=12 playing=true".
    private let musicState: () -> String
    private let logger = Logger(subsystem: "app.blossomstack.dimsum", category: "playback")

    private var itemID: Int?
    private var playerObservations: [NSKeyValueObservation] = []
    private var itemObservations: [NSKeyValueObservation] = []
    private var tokens: [NSObjectProtocol] = []
    private var itemTokens: [NSObjectProtocol] = []
    private var timer: Timer?
    private var tapTask: Task<Void, Never>?
    private var tapContext: AudioTapContext?
    private var detector = AudioFlowDetector()
    private var tapFormatLogged = false
    private var lastStatsNs: UInt64 = 0
    private var lastRangesLog = Date.distantPast
    private var ended = false
    private var lastRoute = ""
    private var displayTokens: [NSObjectProtocol] = []
    private var displayObservation: NSKeyValueObservation?

    private var queue: [DiagEvent] = []
    private var flushTask: Task<Void, Never>?
    private var inFlight = false
    private var flushAgain = false

    init(player: AVPlayer, api: API?, tapEnabled: Bool = true, musicState: @escaping () -> String) {
        self.player = player
        self.api = api
        self.tapEnabled = tapEnabled
        self.musicState = musicState
    }

    // MARK: Lifecycle

    /// Starts watching the player and the audio session. Call once, before the first `bind`.
    func begin(sessionSetup: String) {
        playerObservations = [
            player.observe(\.timeControlStatus, options: [.new]) { [weak self] p, _ in
                let status = p.timeControlStatus, reason = p.reasonForWaitingToPlay, rate = p.rate
                DispatchQueue.main.async {
                    MainActor.assumeIsolated {
                        self?.log("time_control", "status=\(Self.name(status)) reason=\(reason?.rawValue ?? "none") rate=\(rate)")
                        if status == .paused { self?.flush() }
                    }
                }
            },
            player.observe(\.reasonForWaitingToPlay, options: [.new]) { [weak self] p, _ in
                let reason = p.reasonForWaitingToPlay
                DispatchQueue.main.async {
                    MainActor.assumeIsolated { self?.log("waiting_reason", reason?.rawValue ?? "none") }
                }
            },
            player.observe(\.rate, options: [.new]) { [weak self] p, _ in
                let rate = p.rate
                DispatchQueue.main.async {
                    MainActor.assumeIsolated { self?.log("rate", "\(rate)") }
                }
            },
        ]

        playerObservations.append(player.observe(\.isExternalPlaybackActive, options: [.new]) { [weak self] p, _ in
            let active = p.isExternalPlaybackActive
            DispatchQueue.main.async {
                MainActor.assumeIsolated { self?.log("external_playback", "active=\(active)") }
            }
        })
        lastRoute = Self.ports(AVAudioSession.sharedInstance().currentRoute)
        observeDisplayCriteria()

        let nc = NotificationCenter.default
        let session = AVAudioSession.sharedInstance()
        tokens = [
            nc.addObserver(forName: AVAudioSession.routeChangeNotification, object: nil, queue: .main) { [weak self] note in
                let reason = (note.userInfo?[AVAudioSessionRouteChangeReasonKey] as? UInt).flatMap(AVAudioSession.RouteChangeReason.init(rawValue:))
                let old = (note.userInfo?[AVAudioSessionRouteChangePreviousRouteKey] as? AVAudioSessionRouteDescription).map(Self.ports)
                MainActor.assumeIsolated {
                    let s = AVAudioSession.sharedInstance()
                    self?.log("route_change", "reason=\(Self.name(reason)) old=\(old ?? "?") new=\(Self.ports(s.currentRoute)) sample_rate=\(Int(s.sampleRate)) \(Self.sessionSnapshot())")
                }
            },
            nc.addObserver(forName: AVAudioSession.interruptionNotification, object: session, queue: .main) { [weak self] note in
                let type = (note.userInfo?[AVAudioSessionInterruptionTypeKey] as? UInt).flatMap(AVAudioSession.InterruptionType.init(rawValue:))
                let options = (note.userInfo?[AVAudioSessionInterruptionOptionKey] as? UInt) ?? 0
                #if os(iOS)
                let reason = (note.userInfo?[AVAudioSessionInterruptionReasonKey] as? UInt).map { "\($0)" } ?? "none"
                #else
                let reason = "n/a"
                #endif
                MainActor.assumeIsolated {
                    let kind = type == .began ? "began" : type == .ended ? "ended" : "unknown"
                    self?.log("audio_interruption", "type=\(kind) shouldResume=\(options & AVAudioSession.InterruptionOptions.shouldResume.rawValue != 0) reason=\(reason)")
                }
            },
            nc.addObserver(forName: AVAudioSession.silenceSecondaryAudioHintNotification, object: session, queue: .main) { [weak self] note in
                let type = (note.userInfo?[AVAudioSessionSilenceSecondaryAudioHintTypeKey] as? UInt) == AVAudioSession.SilenceSecondaryAudioHintType.begin.rawValue ? "begin" : "end"
                MainActor.assumeIsolated { self?.log("silence_secondary_audio_hint", type) }
            },
            nc.addObserver(forName: AVAudioSession.mediaServicesWereLostNotification, object: session, queue: .main) { [weak self] _ in
                MainActor.assumeIsolated { self?.log("media_services_lost", nil) }
            },
            nc.addObserver(forName: AVAudioSession.mediaServicesWereResetNotification, object: session, queue: .main) { [weak self] _ in
                MainActor.assumeIsolated { self?.log("media_services_reset", nil) }
            },
        ]

        timer = Timer.scheduledTimer(withTimeInterval: 0.5, repeats: true) { [weak self] _ in
            MainActor.assumeIsolated { self?.sample() }
        }
        log("session_setup", sessionSetup)
        log("diag_started", "observers=route,interruption,media_services,silence_hint,external_playback,display \(Self.sessionSnapshot()) music[\(musicState())]")
    }

    /// tvOS only: HDMI mode switches (frame-rate/dynamic-range matching) can drop and re-route audio.
    private func observeDisplayCriteria() {
        #if os(tvOS)
        let nc = NotificationCenter.default
        func manager() -> AVDisplayManager? {
            UIApplication.shared.connectedScenes.compactMap { ($0 as? UIWindowScene)?.windows.first }.first?.avDisplayManager
        }
        func state() -> String {
            guard let m = manager() else { return "no_window" }
            return "matching_enabled=\(m.isDisplayCriteriaMatchingEnabled) switching=\(m.isDisplayModeSwitchInProgress) criteria=\(m.preferredDisplayCriteria != nil)"
        }
        for (name, label) in [(Notification.Name("AVDisplayManagerModeSwitchStartNotification"), "start"),
                              (Notification.Name("AVDisplayManagerModeSwitchEndNotification"), "end"),
                              (Notification.Name("AVDisplayManagerModeSwitchSettingsChangedNotification"), "settings_changed")] {
            displayTokens.append(nc.addObserver(forName: name, object: nil, queue: .main) { [weak self] _ in
                MainActor.assumeIsolated { self?.log("display_mode_switch", "\(label) \(state())") }
            })
        }
        log("display_state", state())
        #endif
    }

    /// Watches `playerItem`, replacing whatever item was watched before. `direct`: a plain file
    /// rather than HLS, which is the only kind that gets the audio tap.
    func bind(_ playerItem: AVPlayerItem, itemID: Int, url: URL, direct: Bool) {
        unbind()
        self.itemID = itemID
        detector = AudioFlowDetector()
        tapFormatLogged = false
        lastStatsNs = clock_gettime_nsec_np(CLOCK_UPTIME_RAW)
        log("item_bound", "path=\(url.path) direct=\(direct) \(Self.sessionSnapshot()) music[\(musicState())]")

        itemObservations = [
            playerItem.observe(\.status, options: [.initial, .new]) { [weak self, weak playerItem] _, _ in
                guard let playerItem else { return }
                let status = playerItem.status, error = Self.describe(playerItem.error)
                DispatchQueue.main.async {
                    MainActor.assumeIsolated {
                        self?.log("item_status", "status=\(Self.name(status))" + (status == .failed ? " error=\(error)" : ""))
                        if status == .failed { self?.flush() }
                    }
                }
            },
            playerItem.observe(\.isPlaybackLikelyToKeepUp, options: [.initial, .new]) { [weak self] i, _ in
                let v = i.isPlaybackLikelyToKeepUp
                DispatchQueue.main.async { MainActor.assumeIsolated { self?.log("likely_to_keep_up", "\(v)") } }
            },
            playerItem.observe(\.isPlaybackBufferEmpty, options: [.initial, .new]) { [weak self] i, _ in
                let v = i.isPlaybackBufferEmpty
                DispatchQueue.main.async { MainActor.assumeIsolated { self?.log("buffer_empty", "\(v)") } }
            },
            playerItem.observe(\.loadedTimeRanges, options: [.new]) { [weak self] i, _ in
                let ranges = i.loadedTimeRanges.map(\.timeRangeValue)
                DispatchQueue.main.async {
                    MainActor.assumeIsolated {
                        guard let self, Date().timeIntervalSince(self.lastRangesLog) >= 5 else { return }
                        self.lastRangesLog = Date()
                        self.log("loaded_ranges", self.rangesSummary(ranges))
                    }
                }
            },
        ]

        let nc = NotificationCenter.default
        itemTokens = [
            nc.addObserver(forName: AVPlayerItem.playbackStalledNotification, object: playerItem, queue: .main) { [weak self, weak playerItem] _ in
                MainActor.assumeIsolated {
                    let ranges = playerItem?.loadedTimeRanges.map(\.timeRangeValue) ?? []
                    self?.log("playback_stalled", self?.rangesSummary(ranges))
                }
            },
            nc.addObserver(forName: AVPlayerItem.failedToPlayToEndTimeNotification, object: playerItem, queue: .main) { [weak self] note in
                let error = Self.describe(note.userInfo?[AVPlayerItemFailedToPlayToEndTimeErrorKey] as? Error)
                MainActor.assumeIsolated {
                    self?.log("failed_to_play_to_end", error)
                    self?.flush()
                }
            },
            nc.addObserver(forName: AVPlayerItem.newErrorLogEntryNotification, object: playerItem, queue: .main) { [weak self, weak playerItem] _ in
                guard let e = playerItem?.errorLog()?.events.last else { return }
                let detail = "status=\(e.errorStatusCode) domain=\(e.errorDomain) comment=\(e.errorComment ?? "-") uri=\(Self.safeURI(e.uri)) server=\(e.serverAddress ?? "-") session=\(e.playbackSessionID ?? "-")"
                MainActor.assumeIsolated {
                    self?.log("error_log_entry", detail)
                    self?.flush()
                }
            },
            nc.addObserver(forName: AVPlayerItem.newAccessLogEntryNotification, object: playerItem, queue: .main) { [weak self, weak playerItem] _ in
                guard let e = playerItem?.accessLog()?.events.last else { return }
                let detail = "requests=\(e.numberOfMediaRequests) stalls=\(e.numberOfStalls) bytes=\(e.numberOfBytesTransferred) transfer_s=\(e.transferDuration) watched_s=\(e.durationWatched) observed_bps=\(Int(e.observedBitrate)) indicated_bps=\(Int(e.indicatedBitrate)) dropped_frames=\(e.numberOfDroppedVideoFrames) overdue=\(e.downloadOverdue) server_changes=\(e.numberOfServerAddressChanges)"
                MainActor.assumeIsolated { self?.log("access_log_entry", detail) }
            },
        ]

        if direct, tapEnabled { attachTap(to: playerItem) } else { log("tap_skipped", direct ? "disabled in settings" : "hls") }
    }

    /// Final flush; stops everything. Safe to call twice.
    func end() {
        guard !ended else { return }
        log("player_dismissed", nil)
        ended = true
        unbind()
        playerObservations.removeAll()
        tokens.forEach(NotificationCenter.default.removeObserver)
        tokens.removeAll()
        displayTokens.forEach(NotificationCenter.default.removeObserver)
        displayTokens.removeAll()
        timer?.invalidate()
        timer = nil
        flush()
    }

    private func unbind() {
        itemObservations.removeAll()
        itemTokens.forEach(NotificationCenter.default.removeObserver)
        itemTokens.removeAll()
        tapTask?.cancel()
        tapTask = nil
        tapContext = nil
    }

    // MARK: Audio tap

    private func attachTap(to playerItem: AVPlayerItem) {
        tapTask = Task { [weak self, weak playerItem] in
            guard let playerItem else { return }
            do {
                let tracks = try await playerItem.asset.loadTracks(withMediaType: .audio)
                guard let self, !Task.isCancelled, self.player.currentItem === playerItem else { return }
                guard let track = tracks.first else {
                    self.log("tap_skipped", "no audio track")
                    return
                }
                let context = AudioTapContext()
                guard let mix = AudioFlowTap.makeMix(for: track, context: context) else {
                    self.log("tap_skipped", "MTAudioProcessingTapCreate failed")
                    return
                }
                self.tapContext = context
                playerItem.audioMix = mix
                self.log("tap_attached", "audio_tracks=\(tracks.count)")
            } catch {
                self?.log("tap_skipped", "loadTracks failed: \(Self.describe(error))")
            }
        }
    }

    /// Twice a second: feed the detector, log what it finds, and now and then a stats line.
    private func sample() {
        let route = Self.ports(AVAudioSession.sharedInstance().currentRoute)
        if route != lastRoute {
            // Backstop in case the route-change notification doesn't arrive (it never has on the Apple TV).
            log("route_poll_change", "old=\(lastRoute) new=\(route) \(Self.sessionSnapshot())")
            lastRoute = route
        }
        guard let context = tapContext else { return }
        let (counters, format) = context.snapshot()
        if format.prepared, !tapFormatLogged {
            tapFormatLogged = true
            log("tap_format", "rate=\(Int(format.sampleRate)) channels=\(format.channels) float=\(format.isFloat) bits=\(format.bitsPerChannel) \(Self.sessionSnapshot())")
        }
        let now = clock_gettime_nsec_np(CLOCK_UPTIME_RAW)
        let input = AudioFlowDetector.Input(nowNs: now, counters: counters, rate: player.rate, position: player.currentTime().seconds)
        for (name, detail) in detector.evaluate(input) {
            log(name, "\(detail) muted=\(player.isMuted) volume=\(player.volume) \(Self.sessionSnapshot())")
            if name == "audio_flow_stopped" || name == "audio_silent" { flush() }
        }
        if player.rate > 0, now &- lastStatsNs > 30_000_000_000 {
            lastStatsNs = now
            log("audio_stats", String(format: "fps=%.0f rms=%.4f frames=%llu callbacks=%llu", detector.framesPerSecond, detector.rms, counters.frames, counters.callbacks) + " \(Self.sessionSnapshot())")
        }
    }

    // MARK: Events

    func log(_ event: String, _ detail: String?) {
        let pos = player.currentTime().seconds
        let e = DiagEvent(ts: Date().timeIntervalSince1970, item: itemID, pos: pos.isFinite ? (pos * 1000).rounded() / 1000 : nil, event: event, detail: detail.map(Self.redact))
        logger.info("item=\(self.itemID ?? -1) pos=\(e.pos ?? -1) \(event, privacy: .public) \(e.detail ?? "", privacy: .public)")
        queue.append(e)
        if queue.count > Self.maxQueued { queue.removeFirst(queue.count - Self.maxQueued) }
        if queue.count >= Self.batchSize {
            flush()
        } else if flushTask == nil {
            flushTask = Task { [weak self] in
                try? await Task.sleep(for: Self.batchInterval)
                guard !Task.isCancelled else { return }
                self?.flush()
            }
        }
    }

    /// Sends what's queued, at most `batchSize` events per request. One request at a time.
    func flush() {
        flushTask?.cancel()
        flushTask = nil
        guard !queue.isEmpty, let api else { return }
        guard !inFlight else {
            flushAgain = true
            return
        }
        let batch = Array(queue.prefix(Self.batchSize))
        queue.removeFirst(batch.count)
        inFlight = true
        Task { [weak self] in
            let ok = (try? await api.postPlaybackDiagnostics(batch)) != nil
            guard let self else { return }
            self.inFlight = false
            if !ok {
                self.queue.insert(contentsOf: batch, at: 0) // retried on the next flush
                if self.queue.count > Self.maxQueued { self.queue.removeFirst(self.queue.count - Self.maxQueued) }
                self.flushAgain = false
            } else if self.flushAgain || self.queue.count >= Self.batchSize {
                self.flushAgain = false
                self.flush()
            }
        }
    }

    // MARK: Formatting

    private func rangesSummary(_ ranges: [CMTimeRange]) -> String {
        let now = player.currentTime().seconds
        let parts = ranges.map { String(format: "%.1f-%.1f", $0.start.seconds, $0.end.seconds) }
        let ahead = ranges.first { $0.start.seconds <= now + 0.5 && now < $0.end.seconds }.map { $0.end.seconds - now }
        return "n=\(ranges.count) [\(parts.joined(separator: ","))] ahead=" + (ahead.map { String(format: "%.1fs", $0) } ?? "none")
    }

    /// Category, mode, route policy and the output the session is using right now.
    nonisolated static func sessionSnapshot() -> String {
        let s = AVAudioSession.sharedInstance()
        return "session[category=\(s.category.rawValue) mode=\(s.mode.rawValue) policy=\(name(s.routeSharingPolicy)) options=\(s.categoryOptions.rawValue) other_audio=\(s.isOtherAudioPlaying) out=\(ports(s.currentRoute)) volume=\(String(format: "%.2f", s.outputVolume)) rate=\(Int(s.sampleRate)) latency=\(String(format: "%.3f", s.outputLatency))s]"
    }

    nonisolated private static func ports(_ route: AVAudioSessionRouteDescription) -> String {
        let outs = route.outputs.map(\.portType.rawValue)
        return outs.isEmpty ? "none" : outs.joined(separator: "+")
    }

    /// Path only: URLs carry the sign-in token in their query.
    nonisolated private static func safeURI(_ uri: String?) -> String {
        guard let uri, var c = URLComponents(string: uri) else { return "-" }
        c.query = nil
        c.fragment = nil
        return c.string ?? "-"
    }

    nonisolated private static func describe(_ error: Error?) -> String {
        guard let error = error as NSError? else { return "none" }
        return "\(error.domain)#\(error.code) \(error.localizedDescription)"
    }

    /// Belt and braces: blank `t=`/`token=` values should one slip into a message.
    nonisolated private static func redact(_ s: String) -> String {
        s.replacingOccurrences(of: #"(?i)([?&\s](?:t|token)=)[^&\s"']+"#, with: "$1<redacted>", options: .regularExpression)
    }

    nonisolated private static func name(_ s: AVPlayer.TimeControlStatus) -> String {
        switch s {
        case .paused: "paused"
        case .waitingToPlayAtSpecifiedRate: "waiting"
        case .playing: "playing"
        @unknown default: "unknown"
        }
    }

    nonisolated private static func name(_ s: AVPlayerItem.Status) -> String {
        switch s {
        case .unknown: "unknown"
        case .readyToPlay: "ready"
        case .failed: "failed"
        @unknown default: "?"
        }
    }

    nonisolated private static func name(_ p: AVAudioSession.RouteSharingPolicy) -> String {
        switch p {
        case .default: "default"
        case .longFormAudio: "longFormAudio"
        case .longFormVideo: "longFormVideo"
        case .independent: "independent"
        @unknown default: "\(p.rawValue)"
        }
    }

    nonisolated private static func name(_ r: AVAudioSession.RouteChangeReason?) -> String {
        switch r {
        case .unknown: "unknown"
        case .newDeviceAvailable: "newDeviceAvailable"
        case .oldDeviceUnavailable: "oldDeviceUnavailable"
        case .categoryChange: "categoryChange"
        case .override: "override"
        case .wakeFromSleep: "wakeFromSleep"
        case .noSuitableRouteForCategory: "noSuitableRouteForCategory"
        case .routeConfigurationChange: "routeConfigurationChange"
        case nil: "?"
        @unknown default: "?"
        }
    }
}
