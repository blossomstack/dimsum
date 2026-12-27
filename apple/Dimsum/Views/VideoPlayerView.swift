import AVKit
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
                        ready = ReadyVideo(request: request, url: try await api.play(request.item, audio: request.audio))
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

/// Apple's own player: HDR and Dolby Vision, Atmos, AirPlay and Picture in Picture.
struct VideoPlayerView: UIViewControllerRepresentable {
    @Environment(AppModel.self) private var model
    let video: ReadyVideo

    func makeCoordinator() -> PlaybackSession {
        PlaybackSession(model: model)
    }

    func makeUIViewController(context: Context) -> AVPlayerViewController {
        try? AVAudioSession.sharedInstance().setCategory(.playback, mode: .moviePlayback)
        let vc = AVPlayerViewController()
        #if os(tvOS)
        vc.appliesPreferredDisplayCriteriaAutomatically = true
        #endif
        context.coordinator.attach(to: vc, video: video)
        return vc
    }

    func updateUIViewController(_ vc: AVPlayerViewController, context: Context) {}

    static func dismantleUIViewController(_ vc: AVPlayerViewController, coordinator: PlaybackSession) {
        coordinator.finish()
    }
}

/// Drives one stretch of watching: saves progress, shows subtitles, moves on to the next episode.
@MainActor
final class PlaybackSession {
    private let model: AppModel
    private let player = AVPlayer()
    private let captions = Captions()
    private var item: Item?
    private var following: [Item] = []
    private var cues: [Cue] = []
    private var lastSaved: Double = 0
    private var timeObserver: Any?
    private var endObserver: NSObjectProtocol?

    init(model: AppModel) {
        self.model = model
    }

    func attach(to vc: AVPlayerViewController, video: ReadyVideo) {
        #if os(iOS)
        player.allowsExternalPlayback = true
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
        start(video.request.item, url: video.url, at: video.request.start, subtitle: video.request.subtitle)
    }

    private func start(_ item: Item, url: URL, at start: Double, subtitle: Subtitle?) {
        self.item = item
        lastSaved = start
        cues = []
        captions.text = nil
        let playerItem = AVPlayerItem(url: url)
        playerItem.externalMetadata = metadata(for: item)
        player.replaceCurrentItem(with: playerItem)
        if start > 0 {
            player.seek(to: CMTime(seconds: start, preferredTimescale: 600), toleranceBefore: .zero, toleranceAfter: .zero)
        }
        player.play()
        if let subtitle { loadCaptions(item, subtitle) }
    }

    private func loadCaptions(_ item: Item, _ subtitle: Subtitle) {
        guard let api = model.api else { return }
        Task {
            guard let text = try? await api.subtitleText(item, subtitle), self.item?.id == item.id else { return }
            cues = Cue.parse(webVTT: text)
        }
    }

    private func tick(_ now: Double) {
        guard now.isFinite else { return }
        let text = cues.first { $0.start <= now && now < $0.end }?.text
        if captions.text != text { captions.text = text }
        if abs(now - lastSaved) >= 15 { save(now) }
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
        guard !following.isEmpty else { return }
        let next = following.removeFirst()
        Task {
            guard let url = try? await api.play(next) else { return }
            let subs = model.subtitleLanguage == nil ? [] : (try? await api.subtitles(next)) ?? []
            let subtitle = subs.first { $0.language == model.subtitleLanguage && !$0.forced }
            start(next, url: url, at: 0, subtitle: subtitle)
        }
    }

    func finish() {
        let now = player.currentTime().seconds
        if lastSaved.isFinite, now.isFinite, now > 0 { save(now) }
        player.pause()
        if let timeObserver { player.removeTimeObserver(timeObserver) }
        if let endObserver { NotificationCenter.default.removeObserver(endObserver) }
        timeObserver = nil
        endObserver = nil
    }

    private func metadata(for item: Item) -> [AVMetadataItem] {
        let title = AVMutableMetadataItem()
        title.identifier = .commonIdentifierTitle
        title.value = item.title as NSString
        var out: [AVMetadataItem] = [title]
        if let context = item.context, !context.isEmpty {
            let sub = AVMutableMetadataItem()
            sub.identifier = .iTunesMetadataTrackSubTitle
            sub.value = context as NSString
            out.append(sub)
        }
        return out
    }
}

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
                    .font(.system(size: 20, weight: .semibold))
                    .multilineTextAlignment(.center)
                    .foregroundStyle(.white)
                    .shadow(color: .black, radius: 2)
                    .padding(.horizontal, 8)
                    .padding(.vertical, 4)
                    .background(.black.opacity(0.35), in: RoundedRectangle(cornerRadius: 6))
                    .padding(.bottom, 24)
                    .padding(.horizontal)
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }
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
