import AVKit
import CoreMedia
import SwiftUI

/// What to play and how: where to start, which audio and subtitles, and what follows.
struct PlayRequest: Identifiable {
    let id = UUID()
    let item: Item
    var start: Double = 0
    var audio: Int?
    var subtitle: Subtitle?
    /// Played one after another when this one ends (the rest of a season).
    var following: [Item] = []
}

/// Asks the server for the URL, then shows the full-screen player.
struct VideoLauncher: ViewModifier {
    @Environment(AppModel.self) private var model
    @Binding var request: PlayRequest?
    @State private var ready: ReadyVideo?
    @State private var error: String?

    func body(content: Content) -> some View {
        content
            .onChange(of: request?.id) { _, _ in
                guard let request, let api = model.api else { return }
                model.audio.pause()
                Task {
                    do {
                        ready = ReadyVideo(request: request, url: try await api.play(request.item, audio: request.audio, hls: model.streamViaHLS))
                        model.watching = true
                    }
                    catch { self.error = error.localizedDescription }
                    self.request = nil
                }
            }
            .fullScreenCover(item: $ready, onDismiss: {
                model.watching = false
                model.progressVersion += 1
            }) { video in
                VideoPlayerView(video: video).ignoresSafeArea()
            }
            .alert("Can't play this", isPresented: Binding(get: { error != nil }, set: { if !$0 { error = nil } })) {
                Button("OK") {}
            } message: { Text(error ?? "") }
    }
}

struct ReadyVideo: Identifiable {
    let request: PlayRequest
    let url: URL
    var id: UUID { request.id }
}

/// A live IPTV channel to play immediately.
struct LivePlayRequest: Identifiable {
    let id = UUID()
    let channel: IptvChannel
}

struct ReadyLiveChannel: Identifiable {
    let id: UUID
    let channel: IptvChannel
    let url: URL
}

/// Asks the server for the live stream URL, then shows the full-screen player.
struct LiveVideoLauncher: ViewModifier {
    @Environment(AppModel.self) private var model
    @Binding var request: LivePlayRequest?
    @State private var ready: ReadyLiveChannel?
    @State private var error: String?

    func body(content: Content) -> some View {
        content
            .onChange(of: request?.id) { _, _ in
                guard let request, let api = model.api else { return }
                model.audio.pause()
                let channel = request.channel
                let reqID = request.id
                Task {
                    do {
                        let url = try await api.playIptvChannel(channel.id)
                        ready = ReadyLiveChannel(id: reqID, channel: channel, url: url)
                        model.watching = true
                    } catch {
                        self.error = error.localizedDescription
                    }
                    self.request = nil
                }
            }
            .fullScreenCover(item: $ready, onDismiss: {
                model.watching = false
            }) { live in
                VideoPlayerView(live: live).ignoresSafeArea()
            }
            .alert("Can't play this channel", isPresented: Binding(get: { error != nil }, set: { if !$0 { error = nil } })) {
                Button("OK") {}
            } message: { Text(error ?? "") }
    }
}

/// Apple's own player: HDR and Dolby Vision, Atmos, AirPlay and Picture in Picture.
struct VideoPlayerView: UIViewControllerRepresentable {
    @Environment(AppModel.self) private var model
    private enum Media {
        case vod(ReadyVideo)
        case live(ReadyLiveChannel)
    }
    private let media: Media

    init(video: ReadyVideo) {
        self.media = .vod(video)
    }

    init(live: ReadyLiveChannel) {
        self.media = .live(live)
    }

    func makeCoordinator() -> PlaybackSession {
        PlaybackSession(model: model)
    }

    func makeUIViewController(context: Context) -> AVPlayerViewController {
        context.coordinator.activateSession()
        let vc = AVPlayerViewController()
        #if os(tvOS)
        vc.appliesPreferredDisplayCriteriaAutomatically = model.matchFrameRate
        #endif
        switch media {
        case .vod(let video):
            context.coordinator.attach(to: vc, video: video)
        case .live(let live):
            context.coordinator.attachLive(to: vc, live: live)
        }
        return vc
    }

    func updateUIViewController(_ vc: AVPlayerViewController, context: Context) {}

    static func dismantleUIViewController(_ vc: AVPlayerViewController, coordinator: PlaybackSession) {
        coordinator.finish()
    }
}

/// Drives one stretch of watching: saves progress, shows subtitles, populates tvOS info/menus/Up Next,
/// and moves on to the next episode.
@MainActor
final class PlaybackSession: NSObject {
    private let model: AppModel
    private let player = AVPlayer()
    private let captions = Captions()
    private weak var controller: AVPlayerViewController?
    private var item: Item?
    private var liveChannel: IptvChannel?
    private var following: [Item] = []
    private var audioTracks: [AudioTrack] = []
    private var subtitles: [Subtitle] = []
    private var activeAudio: Int?
    private var activeSubtitle: Subtitle?
    private var artworkData: Data?
    private var cues: [Cue] = []
    private var lastSaved: Double = 0
    private var isSeeking = false
    private var proposalRejected = false
    private var advancing = false
    private var timeObserver: Any?
    private var endObserver: NSObjectProtocol?
    private var tasks: [Task<Void, Never>] = []
    private var diagnostics: PlaybackDiagnostics?
    /// What setting up the audio session came to, for the diagnostics trace.
    private var sessionSetup = "not run"
    /// Diagnostics toggles, read once so one playback (episodes, audio switches) stays on one setup.
    private lazy var hls = model.streamViaHLS
    /// The route-sharing policy to put back in `finish` when the diagnostics toggle overrode it.
    private var replacedPolicy: AVAudioSession.RouteSharingPolicy?

    init(model: AppModel) {
        self.model = model
    }

    /// Takes the shared audio session for video: category and mode, then active before playback
    /// starts, and keeps the music player from changing either until `finish`.
    func activateSession() {
        model.audio.lockSession()
        let session = AVAudioSession.sharedInstance()
        var problems: [String] = []
        if model.defaultRoutePolicy {
            replacedPolicy = session.routeSharingPolicy
            do { try session.setCategory(.playback, mode: .moviePlayback, policy: .default) } catch { problems.append("setCategory: \(error)") }
        } else {
            do { try session.setCategory(.playback, mode: .moviePlayback) } catch { problems.append("setCategory: \(error)") }
        }
        do { try session.setActive(true) } catch { problems.append("setActive: \(error)") }
        sessionSetup = problems.isEmpty ? "ok" : problems.joined(separator: "; ")
    }

    func attach(to vc: AVPlayerViewController, video: ReadyVideo) {
        controller = vc
        #if os(iOS)
        player.allowsExternalPlayback = true
        #elseif os(tvOS)
        vc.delegate = self
        #endif
        vc.player = player
        let overlay = UIHostingController(rootView: CaptionView(captions: captions))
        overlay.view.backgroundColor = .clear
        overlay.view.isUserInteractionEnabled = false
        overlay.view.frame = vc.contentOverlayView?.bounds ?? .zero
        overlay.view.autoresizingMask = [.flexibleWidth, .flexibleHeight]
        vc.contentOverlayView?.addSubview(overlay.view)
        vc.addChild(overlay)

        timeObserver = player.addPeriodicTimeObserver(forInterval: CMTime(value: 1, timescale: 4), queue: .main) { [weak self] t in
            MainActor.assumeIsolated { self?.tick(t.seconds) }
        }
        endObserver = NotificationCenter.default.addObserver(forName: AVPlayerItem.didPlayToEndTimeNotification, object: nil, queue: .main) { [weak self] note in
            MainActor.assumeIsolated {
                guard let self, (note.object as? AVPlayerItem) === self.player.currentItem else { return }
                self.ended()
            }
        }
        following = video.request.following
        let diagnostics = PlaybackDiagnostics(player: player, api: model.api, tapEnabled: model.audioTap) { [model] in
            let music = model.audio
            return "queue=\(music.queue.count) current=\(music.current.map { String($0.id) } ?? "none") playing=\(music.isPlaying)"
        }
        diagnostics.begin(sessionSetup: "\(sessionSetup) options[hls=\(hls) match_frame_rate=\(model.matchFrameRate) audio_tap=\(model.audioTap) default_route_policy=\(model.defaultRoutePolicy) replaced_policy=\(replacedPolicy.map { "\($0.rawValue)" } ?? "none")]")
        self.diagnostics = diagnostics
        start(video.request.item, url: video.url, at: video.request.start, audio: video.request.audio, subtitle: video.request.subtitle)
    }

    func attachLive(to vc: AVPlayerViewController, live: ReadyLiveChannel) {
        controller = vc
        #if os(iOS)
        player.allowsExternalPlayback = true
        #endif
        vc.player = player
        cancelTasks()
        item = nil
        liveChannel = live.channel
        artworkData = nil
        lastSaved = .infinity
        isSeeking = false

        let playerItem = AVPlayerItem(url: live.url)
        playerItem.externalMetadata = buildLiveMetadata(for: live.channel, artwork: nil)
        player.replaceCurrentItem(with: playerItem)
        player.play()

        #if os(tvOS)
        updateLiveTransportBarMenus()
        #endif

        if let logoURL = live.channel.logoURL {
            let channelID = live.channel.id
            track(Task { [weak self] in
                guard let data = await Self.fetchImageData(from: logoURL),
                      let self, !Task.isCancelled, self.liveChannel?.id == channelID,
                      self.player.currentItem === playerItem else { return }
                self.artworkData = data
                if let ch = self.liveChannel {
                    playerItem.externalMetadata = self.buildLiveMetadata(for: ch, artwork: data)
                }
            })
        }
    }

    private func start(_ item: Item, url: URL, at start: Double, audio: Int?, subtitle: Subtitle?) {
        cancelTasks()
        self.item = item
        audioTracks = []
        subtitles = []
        activeAudio = audio
        activeSubtitle = subtitle
        artworkData = nil
        lastSaved = start
        isSeeking = start > 0
        proposalRejected = false
        advancing = false
        cues = []
        captions.text = nil

        let playerItem = AVPlayerItem(url: url)
        playerItem.externalMetadata = buildMetadata(for: item, audio: [], subtitles: [], artwork: nil)
        player.replaceCurrentItem(with: playerItem)
        diagnostics?.bind(playerItem, itemID: item.id, url: url, direct: !Self.isHLS(url))
        if start > 0 {
            let target = CMTime(seconds: start, preferredTimescale: 600)
            player.seek(to: target, toleranceBefore: .zero, toleranceAfter: .zero) { [weak self] _ in
                Task { @MainActor in self?.isSeeking = false }
            }
        }
        player.play()

        #if os(tvOS)
        updateTransportBarMenus()
        #endif

        if let subtitle { loadCaptions(item, subtitle) }
        loadItemExtras(for: item, playerItem: playerItem, hadExplicitSubtitle: subtitle != nil)
    }

    private static func isHLS(_ url: URL) -> Bool {
        url.pathExtension == "m3u8" || url.path.contains("/hls/")
    }

    private func cancelTasks() {
        tasks.forEach { $0.cancel() }
        tasks.removeAll()
    }

    private func track(_ task: Task<Void, Never>) {
        tasks.append(task)
    }

    private func loadItemExtras(for item: Item, playerItem: AVPlayerItem, hadExplicitSubtitle: Bool) {
        guard let api = model.api else { return }

        // Fetch artwork for the swipe-down Info panel.
        track(Task { [weak self] in
            var data = await Self.fetchImageData(from: api.image(item))
            if data == nil, item.kind == "episode" {
                data = await Self.fetchImageData(from: api.image(item.id, still: true))
            }
            guard let self, !Task.isCancelled, self.item?.id == item.id,
                  self.player.currentItem === playerItem, let data else { return }
            self.artworkData = data
            self.refreshMetadata(on: playerItem)
        })

        // Fetch server audio tracks and subtitles for metadata and tvOS transport bar menus.
        track(Task { [weak self] in
            async let detailTask = try? api.detail(item.id)
            async let subsTask = try? api.subtitles(item)
            let media = await detailTask?.1
            let subs = await subsTask ?? []
            guard let self, !Task.isCancelled, self.item?.id == item.id else { return }
            self.audioTracks = media?.audio ?? []
            if self.activeAudio == nil {
                self.activeAudio = self.audioTracks.first?.index
            }
            self.subtitles = subs
            if !hadExplicitSubtitle, self.activeSubtitle == nil, let lang = self.model.subtitleLanguage {
                if let match = subs.first(where: { $0.language == lang && !$0.forced }) ?? subs.first(where: { $0.language == lang }) {
                    self.activeSubtitle = match
                    self.loadCaptions(item, match)
                }
            }
            if let current = self.player.currentItem {
                self.refreshMetadata(on: current)
            }
            #if os(tvOS)
            self.updateTransportBarMenus()
            #endif
        })

        #if os(tvOS)
        if item.kind == "episode" {
            loadUpNextProposal(for: item, playerItem: playerItem)
        }
        #endif
    }

    private func loadCaptions(_ item: Item, _ subtitle: Subtitle) {
        guard let api = model.api else { return }
        track(Task { [weak self] in
            guard let text = try? await api.subtitleText(item, subtitle),
                  let self, !Task.isCancelled, self.item?.id == item.id,
                  self.activeSubtitle?.id == subtitle.id else { return }
            self.cues = Cue.parse(webVTT: text)
        })
    }

    private func tick(_ now: Double) {
        guard now.isFinite else { return }
        let text = cues.first { $0.start <= now && now < $0.end }?.text
        if captions.text != text { captions.text = text }
        if !isSeeking, abs(now - lastSaved) >= 15 { save(now) }
    }

    private func save(_ position: Double) {
        guard let item, let api = model.api, position.isFinite else { return }
        lastSaved = position
        Task { try? await api.saveProgress(item, position: position) }
    }

    private func ended() {
        guard let item, let api = model.api else { return }
        Task { try? await api.setWatched(item, true) }
        lastSaved = .infinity
        guard !proposalRejected, !advancing else { return }
        advanceToNext(markWatched: false)
    }

    private func advanceToNext(markWatched: Bool) {
        guard !advancing, let current = item, let api = model.api, !following.isEmpty else { return }
        advancing = true
        if markWatched {
            Task { try? await api.setWatched(current, true) }
            lastSaved = .infinity
        }
        let next = following.removeFirst()
        let hls = hls
        track(Task { [weak self] in
            guard let url = try? await api.play(next, hls: hls) else {
                self?.advancing = false
                return
            }
            guard let self, !Task.isCancelled else { return }
            let subs = self.model.subtitleLanguage == nil ? [] : (try? await api.subtitles(next)) ?? []
            let subtitle = subs.first { $0.language == self.model.subtitleLanguage && !$0.forced }
                ?? subs.first { $0.language == self.model.subtitleLanguage }
            self.start(next, url: url, at: 0, audio: nil, subtitle: subtitle)
        })
    }

    func finish() {
        cancelTasks()
        let now = player.currentTime().seconds
        if !isSeeking, lastSaved.isFinite, now.isFinite, now > 0 { save(now) }
        player.pause()
        diagnostics?.end()
        diagnostics = nil
        if let replacedPolicy {
            // Put back the policy the diagnostics toggle replaced, so it doesn't leak into music or the next video.
            try? AVAudioSession.sharedInstance().setCategory(.playback, mode: .moviePlayback, policy: replacedPolicy)
            self.replacedPolicy = nil
        }
        model.audio.releaseSession()
        if let timeObserver { player.removeTimeObserver(timeObserver) }
        if let endObserver { NotificationCenter.default.removeObserver(endObserver) }
        timeObserver = nil
        endObserver = nil
        #if os(tvOS)
        controller?.transportBarCustomMenuItems = []
        controller?.delegate = nil
        #endif
    }

    // MARK: Metadata

    private func refreshMetadata(on playerItem: AVPlayerItem) {
        guard let item else { return }
        playerItem.externalMetadata = buildMetadata(for: item, audio: audioTracks, subtitles: subtitles, artwork: artworkData)
    }

    private func buildMetadata(for item: Item, audio: [AudioTrack], subtitles: [Subtitle], artwork: Data?) -> [AVMetadataItem] {
        var out: [AVMetadataItem] = [
            metadataItem(.commonIdentifierTitle, value: item.title as NSString),
        ]

        if let sub = infoSubtitle(for: item, audio: audio, subtitles: subtitles), !sub.isEmpty {
            out.append(metadataItem(.iTunesMetadataTrackSubTitle, value: sub as NSString))
        }

        let details = infoDescription(for: item, audio: audio, subtitles: subtitles)
        if !details.isEmpty {
            out.append(metadataItem(.commonIdentifierDescription, value: details as NSString))
        }

        if let genre = item.genre, !genre.isEmpty {
            out.append(metadataItem(.quickTimeMetadataGenre, value: genre as NSString))
        }

        if let artwork {
            let isPNG = artwork.starts(with: [0x89, 0x50, 0x4E, 0x47])
            let dataType = (isPNG ? kCMMetadataBaseDataType_PNG : kCMMetadataBaseDataType_JPEG) as String
            out.append(metadataItem(.commonIdentifierArtwork, value: artwork as NSData, dataType: dataType))
        }

        return out
    }

    private func buildLiveMetadata(for channel: IptvChannel, artwork: Data?) -> [AVMetadataItem] {
        var out: [AVMetadataItem] = [
            metadataItem(.commonIdentifierTitle, value: channel.name as NSString),
        ]

        var subParts: [String] = []
        if !channel.group.isEmpty { subParts.append(channel.group) }
        if let now = channel.now {
            if !now.title.isEmpty { subParts.append(now.title) }
            subParts.append(now.timeWindow)
        }
        if !subParts.isEmpty {
            out.append(metadataItem(.iTunesMetadataTrackSubTitle, value: subParts.joined(separator: " · ") as NSString))
        }

        var descLines: [String] = []
        if let now = channel.now {
            if !now.description.isEmpty {
                descLines.append(now.description)
            } else if !now.title.isEmpty {
                descLines.append("\(now.title) (\(now.timeWindow))")
            }
        }
        if let next = channel.next, !next.title.isEmpty {
            descLines.append("Up next: \(next.title)")
        }
        if !descLines.isEmpty {
            out.append(metadataItem(.commonIdentifierDescription, value: descLines.joined(separator: "\n") as NSString))
        }

        if !channel.group.isEmpty {
            out.append(metadataItem(.quickTimeMetadataGenre, value: channel.group as NSString))
        }

        if let artwork {
            let isPNG = artwork.starts(with: [0x89, 0x50, 0x4E, 0x47])
            let dataType = (isPNG ? kCMMetadataBaseDataType_PNG : kCMMetadataBaseDataType_JPEG) as String
            out.append(metadataItem(.commonIdentifierArtwork, value: artwork as NSData, dataType: dataType))
        }

        return out
    }

    private func metadataItem(_ identifier: AVMetadataIdentifier, value: NSCopying & NSObjectProtocol, dataType: String? = nil) -> AVMutableMetadataItem {
        let m = AVMutableMetadataItem()
        m.identifier = identifier
        m.extendedLanguageTag = "und"
        m.value = value
        if let dataType { m.dataType = dataType }
        return m
    }

    /// Show + SxxExx for episodes; year, duration, and audio/CC specs for films.
    private func infoSubtitle(for item: Item, audio: [AudioTrack], subtitles: [Subtitle]) -> String? {
        if item.kind == "episode" {
            let code = item.season.flatMap { s in item.episode.map { e in String(format: "S%02dE%02d", s, e) } }
            let joined = [item.show, code].compactMap { $0 }.joined(separator: " · ")
            return joined.isEmpty ? nil : joined
        }
        var parts: [String] = []
        if let year = item.year { parts.append(String(year)) }
        if item.duration > 0 { parts.append(Item.length(item.duration)) }
        if let maxCh = audio.map(\.channels).max() {
            switch maxCh {
            case 8...: parts.append("7.1")
            case 6...: parts.append("5.1")
            case 2: parts.append("Stereo")
            case 1: parts.append("Mono")
            default: break
            }
        }
        if !subtitles.isEmpty { parts.append("CC") }
        return parts.isEmpty ? nil : parts.joined(separator: " · ")
    }

    /// Media details shown in the tvOS swipe-down Info panel.
    private func infoDescription(for item: Item, audio: [AudioTrack], subtitles: [Subtitle]) -> String {
        var lines: [String] = []
        var summary: [String] = []
        if item.kind == "episode" {
            summary.append(item.title)
            if let s = item.season, let e = item.episode { summary.append("Season \(s), Episode \(e)") }
        }
        if item.duration > 0 { summary.append(Item.length(item.duration)) }
        if let genre = item.genre, !genre.isEmpty { summary.append(genre) }
        summary.append(item.library)
        if !summary.isEmpty { lines.append(summary.joined(separator: " · ")) }

        if !audio.isEmpty {
            let selected = audio.first { $0.index == activeAudio } ?? audio.first
            if audio.count == 1, let track = selected {
                lines.append("Audio: \(track.label)")
            } else {
                lines.append("Audio: \(audio.map(\.label).joined(separator: ", "))")
            }
        }
        if !subtitles.isEmpty {
            lines.append("Subtitles: \(subtitles.map(\.label).joined(separator: ", "))")
        }
        return lines.joined(separator: "\n")
    }

    private static func fetchImageData(from url: URL) async -> Data? {
        guard let (data, response) = try? await URLSession.shared.data(from: url),
              (response as? HTTPURLResponse).map({ (200..<300).contains($0.statusCode) }) ?? true,
              UIImage(data: data) != nil else { return nil }
        return data
    }

    // MARK: tvOS transport bar menus & Up Next

    #if os(tvOS)
    private func updateTransportBarMenus() {
        guard let controller else { return }
        var menus: [UIMenuElement] = []

        if !subtitles.isEmpty {
            let off = UIAction(title: "Off", state: activeSubtitle == nil ? .on : .off) { [weak self] _ in
                self?.selectSubtitle(nil)
            }
            let subActions = subtitles.map { sub in
                UIAction(title: sub.label, state: activeSubtitle?.id == sub.id ? .on : .off) { [weak self] _ in
                    self?.selectSubtitle(sub)
                }
            }
            let icon = UIImage(systemName: activeSubtitle == nil ? "captions.bubble" : "captions.bubble.fill")
            let subMenu = UIMenu(
                title: "Subtitles",
                image: icon,
                identifier: UIMenu.Identifier("dimsum.subtitles"),
                options: .singleSelection,
                children: [off] + subActions
            )
            menus.append(subMenu)
        }

        if !audioTracks.isEmpty {
            let selected = activeAudio ?? audioTracks.first?.index
            let audioActions = audioTracks.map { track in
                UIAction(title: track.label, state: selected == track.index ? .on : .off) { [weak self] _ in
                    self?.selectAudio(track)
                }
            }
            let audioMenu = UIMenu(
                title: "Audio",
                image: UIImage(systemName: "speaker.wave.2"),
                identifier: UIMenu.Identifier("dimsum.audio"),
                options: .singleSelection,
                children: audioActions
            )
            menus.append(audioMenu)
        }

        controller.transportBarCustomMenuItems = menus
    }

    private func updateLiveTransportBarMenus() {
        guard let controller, let channel = liveChannel else { return }
        let fav = channel.favorite
        let action = UIAction(
            title: fav ? "Remove from Favorites" : "Add to Favorites",
            image: UIImage(systemName: fav ? "heart.fill" : "heart")
        ) { [weak self] _ in
            guard let self, var current = self.liveChannel else { return }
            self.model.toggleIptvFavorite(current)
            current.favorite.toggle()
            self.liveChannel = current
            self.updateLiveTransportBarMenus()
        }
        controller.transportBarCustomMenuItems = [action]
    }

    private func selectSubtitle(_ subtitle: Subtitle?) {
        activeSubtitle = subtitle
        model.subtitleLanguage = subtitle?.language
        cues = []
        captions.text = nil
        if let subtitle, let item {
            loadCaptions(item, subtitle)
        }
        updateTransportBarMenus()
    }

    private func selectAudio(_ audioTrack: AudioTrack) {
        guard let item, let api = model.api else { return }
        let current = activeAudio ?? audioTracks.first?.index
        guard current != audioTrack.index else { return }
        activeAudio = audioTrack.index
        updateTransportBarMenus()

        let position = player.currentTime().seconds
        let wasPlaying = player.rate != 0
        let existingProposal = player.currentItem?.nextContentProposal
        let hls = hls

        track(Task { [weak self] in
            guard let url = try? await api.play(item, audio: audioTrack.index, hls: hls),
                  let self, !Task.isCancelled, self.item?.id == item.id,
                  self.activeAudio == audioTrack.index else { return }
            let replacement = AVPlayerItem(url: url)
            replacement.externalMetadata = self.buildMetadata(for: item, audio: self.audioTracks, subtitles: self.subtitles, artwork: self.artworkData)
            if !self.proposalRejected {
                replacement.nextContentProposal = existingProposal
            }
            self.isSeeking = position.isFinite && position > 0
            self.player.replaceCurrentItem(with: replacement)
            self.diagnostics?.bind(replacement, itemID: item.id, url: url, direct: !Self.isHLS(url))
            if position.isFinite, position > 0 {
                let target = CMTime(seconds: position, preferredTimescale: 600)
                self.player.seek(to: target, toleranceBefore: .zero, toleranceAfter: .zero) { [weak self] _ in
                    Task { @MainActor in self?.isSeeking = false }
                }
            }
            if wasPlaying { self.player.play() }
        })
    }

    private func loadUpNextProposal(for item: Item, playerItem: AVPlayerItem) {
        guard let api = model.api else { return }
        track(Task { [weak self] in
            guard let self else { return }
            if self.following.isEmpty, let showName = item.show {
                let show = await self.model.loadShow(ShowRef(library: item.library, name: showName))
                guard !Task.isCancelled, self.item?.id == item.id else { return }
                self.following = show?.after(item) ?? []
            }
            guard let next = self.following.first else { return }

            var previewData = await Self.fetchImageData(from: api.image(next.id, still: true))
            if previewData == nil {
                previewData = await Self.fetchImageData(from: api.image(next))
            }
            let previewImage = previewData.flatMap(UIImage.init(data:))

            guard !Task.isCancelled, self.item?.id == item.id,
                  self.player.currentItem === playerItem, !self.proposalRejected else { return }

            let duration = item.duration > 0 ? item.duration : playerItem.duration.seconds
            guard duration.isFinite, duration > 5 else { return }
            let lead = min(15.0, duration * 0.25)
            let transition = CMTime(seconds: max(1.0, duration - lead), preferredTimescale: 600)
            let title = [next.episodeCode, next.title].compactMap { $0 }.joined(separator: " · ")

            let proposal = AVContentProposal(contentTimeForTransition: transition, title: title, previewImage: previewImage)
            proposal.automaticAcceptanceInterval = lead
            proposal.metadata = self.buildMetadata(for: next, audio: [], subtitles: [], artwork: previewData)
            playerItem.nextContentProposal = proposal
        })
    }
    #endif
}

#if os(tvOS)
extension PlaybackSession: AVPlayerViewControllerDelegate {
    func playerViewController(_ playerViewController: AVPlayerViewController, shouldPresent proposal: AVContentProposal) -> Bool {
        true
    }

    func playerViewController(_ playerViewController: AVPlayerViewController, didAccept proposal: AVContentProposal) {
        advanceToNext(markWatched: true)
    }

    func playerViewController(_ playerViewController: AVPlayerViewController, didReject proposal: AVContentProposal) {
        proposalRejected = true
    }
}
#endif

@Observable
final class Captions {
    var text: String?
}

struct CaptionView: View {
    let captions: Captions

    var body: some View {
        VStack {
            Spacer()
            if let text = captions.text {
                Text(text)
                    .font(.system(size: fontSize, weight: .semibold))
                    .multilineTextAlignment(.center)
                    .foregroundStyle(.white)
                    .shadow(color: .black, radius: 2)
                    .padding(.horizontal, horizontalPadding)
                    .padding(.vertical, verticalPadding)
                    .background(.black.opacity(0.45), in: RoundedRectangle(cornerRadius: 8))
                    .padding(.bottom, bottomPadding)
                    .padding(.horizontal)
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }

    #if os(tvOS)
    private let fontSize: CGFloat = 38
    private let horizontalPadding: CGFloat = 16
    private let verticalPadding: CGFloat = 8
    private let bottomPadding: CGFloat = 60
    #else
    private let fontSize: CGFloat = 20
    private let horizontalPadding: CGFloat = 8
    private let verticalPadding: CGFloat = 4
    private let bottomPadding: CGFloat = 24
    #endif
}

struct Cue: Equatable {
    let start: Double
    let end: Double
    let text: String

    static func parse(webVTT: String) -> [Cue] {
        let blocks = webVTT.replacingOccurrences(of: "\r\n", with: "\n").components(separatedBy: "\n\n")
        return blocks.compactMap { block -> Cue? in
            let lines = block.split(separator: "\n", omittingEmptySubsequences: false).map(String.init)
            guard let timing = lines.firstIndex(where: { $0.contains("-->") }) else { return nil }
            let ends = lines[timing].components(separatedBy: "-->")
            guard ends.count == 2,
                  let start = seconds(ends[0]),
                  let end = seconds(ends[1].split(separator: " ", omittingEmptySubsequences: true).first.map(String.init) ?? "")
            else { return nil }
            let text = lines[(timing + 1)...]
                .joined(separator: "\n")
                .replacingOccurrences(of: "<[^>]+>", with: "", options: .regularExpression)
                .replacingOccurrences(of: "&amp;", with: "&")
                .replacingOccurrences(of: "&lt;", with: "<")
                .replacingOccurrences(of: "&gt;", with: ">")
                .trimmingCharacters(in: .whitespacesAndNewlines)
            return text.isEmpty ? nil : Cue(start: start, end: end, text: text)
        }
        .sorted { $0.start < $1.start }
    }

    /// "01:02:03.456" or "02:03.456".
    static func seconds(_ s: String) -> Double? {
        let parts = s.trimmingCharacters(in: .whitespaces).split(separator: ":").map { Double($0) }
        guard !parts.isEmpty, parts.allSatisfy({ $0 != nil }) else { return nil }
        return parts.reduce(0) { $0 * 60 + $1! }
    }
}
