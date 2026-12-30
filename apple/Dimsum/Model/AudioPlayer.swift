import AVFoundation
import MediaPlayer
import Observation
#if canImport(UIKit)
import UIKit
#endif

enum RepeatMode: CaseIterable {
    case off, all, one

    var symbol: String {
        self == .one ? "repeat.1" : "repeat"
    }

    var label: String {
        switch self {
        case .off: "Repeat Off"
        case .all: "Repeat All"
        case .one: "Repeat One"
        }
    }
}

/// Plays a queue of tracks, in the background too, and keeps the system's
/// Now Playing screen and remote buttons in step.
@Observable
final class AudioPlayer {
    private(set) var queue: [Item] = []
    private(set) var index = 0
    private(set) var isPlaying = false
    private(set) var elapsed: Double = 0
    private(set) var shuffled = false
    private(set) var repeatMode: RepeatMode = .off
    /// The queue in the order it was given, to undo shuffling.
    @ObservationIgnored private var original: [Item] = []

    /// True while the video player owns the shared audio session: music must not change its
    /// category or mode then (`VideoPlayerView` sets it, and clears it with `releaseSession`).
    @ObservationIgnored private(set) var sessionLocked = false
    @ObservationIgnored private let player = AVPlayer()
    @ObservationIgnored private var api: API?
    @ObservationIgnored private var timeObserver: Any?
    @ObservationIgnored private var endObserver: NSObjectProtocol?
    @ObservationIgnored private var artwork: MPMediaItemArtwork?
    /// The album a track is on, for its cover and the system's Now Playing.
    @ObservationIgnored var album: (Item) -> Album? = { _ in nil }

    var current: Item? { queue.indices.contains(index) ? queue[index] : nil }
    var upNext: ArraySlice<Item> { queue.indices.contains(index) ? queue[(index + 1)...] : [] }

    init() {
        timeObserver = player.addPeriodicTimeObserver(forInterval: CMTime(seconds: 1, preferredTimescale: 2), queue: .main) { [weak self] t in
            self?.elapsed = t.seconds
            self?.updateNowPlaying()
        }
        endObserver = NotificationCenter.default.addObserver(forName: AVPlayerItem.didPlayToEndTimeNotification, object: nil, queue: .main) { [weak self] note in
            guard let self, (note.object as? AVPlayerItem) === self.player.currentItem else { return }
            self.trackEnded()
        }
        let center = MPRemoteCommandCenter.shared()
        center.playCommand.addTarget { [weak self] _ in self?.resume(); return .success }
        center.pauseCommand.addTarget { [weak self] _ in self?.pause(); return .success }
        center.togglePlayPauseCommand.addTarget { [weak self] _ in self?.toggle(); return .success }
        center.nextTrackCommand.addTarget { [weak self] _ in self?.next(); return .success }
        center.previousTrackCommand.addTarget { [weak self] _ in self?.previous(); return .success }
        center.changePlaybackPositionCommand.addTarget { [weak self] event in
            guard let e = event as? MPChangePlaybackPositionCommandEvent else { return .commandFailed }
            self?.player.seek(to: CMTime(seconds: e.positionTime, preferredTimescale: 600))
            return .success
        }
    }

    func play(_ tracks: [Item], from start: Int, api: API) {
        self.api = api
        original = tracks
        queue = tracks
        index = start
        shuffled = false
        load()
    }

    /// Plays `tracks` from `start`, or toggles play/pause if that track is already loaded.
    func playOrToggle(_ tracks: [Item], from start: Int, api: API) {
        if tracks.indices.contains(start), current?.id == tracks[start].id {
            toggle()
        } else {
            play(tracks, from: start, api: api)
        }
    }

    func cycleRepeatMode() {
        switch repeatMode {
        case .off: repeatMode = .all
        case .all: repeatMode = .one
        case .one: repeatMode = .off
        }
    }

    /// Plays everything in a random order.
    func shuffle(_ tracks: [Item], api: API) {
        guard !tracks.isEmpty else { return }
        self.api = api
        original = tracks
        queue = tracks.shuffled()
        index = 0
        shuffled = true
        load()
    }

    /// Shuffles or restores what is left after the current track.
    func toggleShuffle() {
        guard let now = current else { return }
        if shuffled {
            queue = original
            index = queue.firstIndex(of: now) ?? 0
        } else {
            queue = [now] + original.filter { $0 != now }.shuffled()
            index = 0
        }
        shuffled.toggle()
    }

    func jump(to i: Int) {
        guard queue.indices.contains(i) else { return }
        index = i
        load()
    }

    func seek(to seconds: Double) {
        elapsed = seconds
        player.seek(to: CMTime(seconds: seconds, preferredTimescale: 600))
        updateNowPlaying()
    }

    func toggle() { isPlaying ? pause() : resume() }

    func pause() {
        player.pause()
        isPlaying = false
        // Where it stopped, not the last periodic tick, so Now Playing shows the right time.
        let now = player.currentTime().seconds
        if now.isFinite { elapsed = now }
        updateNowPlaying()
    }

    func resume() {
        guard current != nil else { return }
        if !sessionLocked { try? AVAudioSession.sharedInstance().setActive(true) }
        player.play()
        isPlaying = true
        updateNowPlaying()
    }

    func next() {
        if index + 1 < queue.count {
            index += 1
            load()
        } else if repeatMode == .all, !queue.isEmpty {
            index = 0
            load()
        } else {
            pause()
        }
    }

    private func trackEnded() {
        switch repeatMode {
        case .one:
            elapsed = 0
            player.seek(to: .zero) { [weak self] _ in
                self?.resume()
            }
        case .all:
            guard !queue.isEmpty else { pause(); return }
            if queue.count == 1 {
                elapsed = 0
                player.seek(to: .zero) { [weak self] _ in
                    self?.resume()
                }
            } else {
                index = (index + 1) % queue.count
                load()
            }
        case .off:
            next()
        }
    }

    func previous() {
        if elapsed > 3 || index == 0 {
            player.seek(to: .zero)
        } else {
            index -= 1
            load()
        }
    }

    func stop() {
        player.replaceCurrentItem(with: nil)
        queue = []
        original = []
        isPlaying = false
        MPNowPlayingInfoCenter.default().nowPlayingInfo = nil
    }

    /// The video player takes the audio session; until `releaseSession`, music leaves it alone.
    func lockSession() { sessionLocked = true }

    /// The video player is done: music takes its own category and mode back.
    func releaseSession() {
        sessionLocked = false
        if current != nil { applySession() }
    }

    private func applySession() {
        guard !sessionLocked else { return }
        #if os(iOS)
        try? AVAudioSession.sharedInstance().setCategory(.playback, mode: .default, policy: .longFormAudio)
        #else
        try? AVAudioSession.sharedInstance().setCategory(.playback, mode: .default)
        #endif
    }

    private func load() {
        guard let api, let item = current else { return }
        applySession()
        elapsed = 0
        artwork = nil
        Task { @MainActor in
            do {
                let url = try await api.play(item)
                guard current?.id == item.id else { return }
                player.replaceCurrentItem(with: AVPlayerItem(url: url))
                resume()
                await loadArtwork(for: item, api: api)
            } catch {
                next()
            }
        }
    }

    @MainActor
    private func loadArtwork(for item: Item, api: API) async {
        #if canImport(UIKit)
        guard let (data, _) = try? await URLSession.shared.data(from: api.image(album(item)?.cover ?? item.id)),
              let image = UIImage(data: data), current?.id == item.id else { return }
        artwork = MPMediaItemArtwork(boundsSize: image.size) { _ in image }
        updateNowPlaying()
        #endif
    }

    private func updateNowPlaying() {
        guard let item = current else { return }
        var info: [String: Any] = [
            MPMediaItemPropertyTitle: item.title,
            MPMediaItemPropertyPlaybackDuration: item.duration,
            MPNowPlayingInfoPropertyElapsedPlaybackTime: elapsed,
            MPNowPlayingInfoPropertyPlaybackRate: isPlaying ? 1.0 : 0.0,
        ]
        if let artist = item.artist { info[MPMediaItemPropertyArtist] = artist }
        if let album = item.album { info[MPMediaItemPropertyAlbumTitle] = album }
        if let artist = album(item)?.artist ?? item.albumArtist { info[MPMediaItemPropertyAlbumArtist] = artist }
        if let genre = item.genre { info[MPMediaItemPropertyGenre] = genre }
        if let n = item.track { info[MPMediaItemPropertyAlbumTrackNumber] = n }
        if let n = item.disc { info[MPMediaItemPropertyDiscNumber] = n }
        if let date = item.releaseDate.flatMap(Item.date) { info[MPMediaItemPropertyReleaseDate] = date }
        if let artwork { info[MPMediaItemPropertyArtwork] = artwork }
        MPNowPlayingInfoCenter.default().nowPlayingInfo = info
    }
}
