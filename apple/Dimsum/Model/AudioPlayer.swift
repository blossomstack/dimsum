import AVFoundation
import MediaPlayer
import Observation
#if canImport(UIKit)
import UIKit
#endif

/// Plays a queue of tracks, in the background too, and keeps the system's
/// Now Playing screen and remote buttons in step.
@Observable
final class AudioPlayer {
    private(set) var queue: [Item] = []
    private(set) var index = 0
    private(set) var isPlaying = false
    private(set) var elapsed: Double = 0

    @ObservationIgnored private let player = AVPlayer()
    @ObservationIgnored private var api: API?
    @ObservationIgnored private var timeObserver: Any?
    @ObservationIgnored private var endObserver: NSObjectProtocol?
    @ObservationIgnored private var artwork: MPMediaItemArtwork?

    var current: Item? { queue.indices.contains(index) ? queue[index] : nil }

    init() {
        timeObserver = player.addPeriodicTimeObserver(forInterval: CMTime(seconds: 1, preferredTimescale: 2), queue: .main) { [weak self] t in
            self?.elapsed = t.seconds
            self?.updateNowPlaying()
        }
        endObserver = NotificationCenter.default.addObserver(forName: AVPlayerItem.didPlayToEndTimeNotification, object: nil, queue: .main) { [weak self] note in
            guard let self, (note.object as? AVPlayerItem) === self.player.currentItem else { return }
            self.next()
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
        queue = tracks
        index = start
        load()
    }

    func toggle() { isPlaying ? pause() : resume() }

    func pause() {
        player.pause()
        isPlaying = false
        updateNowPlaying()
    }

    func resume() {
        guard current != nil else { return }
        try? AVAudioSession.sharedInstance().setActive(true)
        player.play()
        isPlaying = true
        updateNowPlaying()
    }

    func next() {
        guard index + 1 < queue.count else { pause(); return }
        index += 1
        load()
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
        isPlaying = false
        MPNowPlayingInfoCenter.default().nowPlayingInfo = nil
    }

    private func load() {
        guard let api, let item = current else { return }
        try? AVAudioSession.sharedInstance().setCategory(.playback, mode: .default)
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
        guard let (data, _) = try? await URLSession.shared.data(from: api.image(item)),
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
        if let artwork { info[MPMediaItemPropertyArtwork] = artwork }
        MPNowPlayingInfoCenter.default().nowPlayingInfo = info
    }
}
