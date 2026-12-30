import SwiftUI

/// A film, home video or episode: the frame full-bleed behind its title, Play or Resume,
/// sound and subtitles, watched; then what comes next and the file's details.
struct ItemDetailView: View {
    @Environment(AppModel.self) private var model
    @State var item: Item
    @State private var audioTracks: [AudioTrack] = []
    @State private var resolution: String?
    @State private var subtitles: [Subtitle] = []
    @State private var audio: Int?
    @State private var subtitle: Subtitle?
    @State private var following: [Item] = []
    @State private var playing: PlayRequest?

    init(item: Item) {
        _item = State(initialValue: item)
    }

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: DS.shelfGap) {
                HeroHeader(backdrop: model.still(item), eyebrow: eyebrow, title: item.title, meta: facts, badges: badges,
                           progress: item.watched ? nil : item.progress.map { ($0, item.timeText) }, height: heroHeight) {
                    actions
                }
                .overlay(alignment: .bottomTrailing) {
                    PosterInset(url: model.image(item)).pageMargins().padding(.bottom, posterBottom)
                }
                if !following.isEmpty {
                    Shelf(title: following.count == 1 ? "Next Episode" : "More Episodes") {
                        ForEach(following.prefix(10)) { ep in
                            NavigationLink(value: ep) {
                                LandscapeCard(url: model.still(ep), eyebrow: ep.episodeCode, title: ep.title, subtitle: ep.timeText,
                                              progress: ep.progress, watched: ep.watched)
                            }
                            .lockupButton()
                        }
                    }
                }
                information.pageMargins()
            }
            .padding(.bottom, DS.shelfGap)
        }
        .ignoresSafeArea(edges: [.top, .horizontal])
        .canvas()
        .miniPlayerClearance()
        #if os(iOS)
        .navigationBarTitleDisplayMode(.inline)
        .toolbarBackground(.hidden, for: .navigationBar)
        #endif
        .hidesTabBarOnTV()
        .modifier(VideoLauncher(request: $playing))
        .task { await loadOptions() }
        .task(id: model.progressVersion) { await refresh() }
    }

    #if os(tvOS)
    private let posterBottom: CGFloat = 60
    private let heroHeight: CGFloat = 1080
    #else
    private let posterBottom: CGFloat = 150
    private let heroHeight: CGFloat = 520
    #endif

    private var eyebrow: String {
        if item.kind == "episode" { return [item.show, item.episodeCode].compactMap { $0 }.joined(separator: " · ") }
        return item.library
    }

    /// `2021 · 2h 4m · 4K · DTS-HD MA 7.1`: the sound is the chosen track's, as it is in the file.
    private var facts: [String] {
        [item.kind == "episode" ? nil : item.year.map(String.init), Item.length(item.duration), resolution,
         selectedAudio?.formatName, item.watched ? "Watched" : nil]
            .compactMap { $0 }
    }

    private var selectedAudio: AudioTrack? {
        audioTracks.first { $0.index == audio } ?? audioTracks.first
    }

    /// What the file has, as badges: subtitles.
    private var badges: [String] {
        subtitles.isEmpty ? [] : ["CC"]
    }

    @ViewBuilder private var actions: some View {
        if item.position > 0 && !item.watched {
            Button { play(from: item.position) } label: { Label("Resume", systemImage: "play.fill") }
                .dsButton(.primary)
            Button { play(from: 0) } label: { Label("From Start", systemImage: "arrow.counterclockwise") }
                .dsButton(.secondary)
        } else {
            Button { play(from: 0) } label: { Label("Play", systemImage: "play.fill") }
                .dsButton(.primary)
        }
        if audioTracks.count > 1 {
            Menu {
                Picker("Audio", selection: $audio) {
                    ForEach(audioTracks) { Text($0.label).tag(Optional($0.index)) }
                }
            } label: {
                Label("Audio", systemImage: "speaker.wave.2").labelStyle(.iconOnly)
            }
            .dsButton(.icon)
            .accessibilityLabel("Audio")
        }
        if !subtitles.isEmpty {
            Menu {
                Picker("Subtitles", selection: $subtitle) {
                    Text("Off").tag(Subtitle?.none)
                    ForEach(subtitles) { Text($0.label).tag(Optional($0)) }
                }
            } label: {
                Label("Subtitles", systemImage: subtitle == nil ? "captions.bubble" : "captions.bubble.fill").labelStyle(.iconOnly)
            }
            .dsButton(.icon)
            .accessibilityLabel("Subtitles")
            .onChange(of: subtitle) { _, new in model.subtitleLanguage = new?.language }
        }
        if item.kind != "episode" {
            FavoriteButton(favorite: item.favorite, item: item).dsButton(.icon)
        }
        Button { toggleWatched() } label: {
            Label(item.watched ? "Mark as Unwatched" : "Mark as Watched",
                  systemImage: item.watched ? "checkmark.circle.fill" : "checkmark")
                .labelStyle(.iconOnly)
        }
        .dsButton(.icon)
        .accessibilityLabel(item.watched ? "Mark as Unwatched" : "Mark as Watched")
    }

    /// Apple TV's "Information" block, from what the file itself says.
    private var information: some View {
        VStack(alignment: .leading, spacing: DS.headerGap) {
            SectionHeader(title: "Information")
            Grid(alignment: .leadingFirstTextBaseline, horizontalSpacing: 40, verticalSpacing: 12) {
                row("Length", Item.clock(item.duration))
                if let year = item.year { row("Year", String(year)) }
                row("Folder", item.library)
                if !audioTracks.isEmpty { row("Audio", audioTracks.map(\.label).joined(separator: "\n")) }
                row("Subtitles", subtitles.isEmpty ? "None" : subtitles.map(\.label).joined(separator: "\n"))
            }
            .padding(DS.headerGap * 1.4)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(DS.Color.raised, in: RoundedRectangle(cornerRadius: DS.radius, style: .continuous))
        }
    }

    private func row(_ label: String, _ value: String) -> some View {
        GridRow {
            Text(label).foregroundStyle(DS.Color.tertiary)
            Text(value).foregroundStyle(DS.Color.secondary)
        }
        .font(DS.Font.cardSubtitle)
    }

    private func play(from start: Double) {
        playing = PlayRequest(item: item, start: start, audio: audio, subtitle: subtitle, following: following)
    }

    private func toggleWatched() {
        guard let api = model.api else { return }
        let target = !item.watched
        Task {
            if let updated = try? await api.setWatched(item, target) {
                item = updated
                model.progressVersion += 1
            }
        }
    }

    private func refresh() async {
        guard let api = model.api, let (fresh, _) = try? await api.detail(item.id) else { return }
        item = fresh
    }

    private func loadOptions() async {
        guard let api = model.api else { return }
        if let (_, media) = try? await api.detail(item.id) {
            audioTracks = media.audio
            audio = media.audio.first?.index
            resolution = media.video?.resolution
        }
        subtitles = (try? await api.subtitles(item)) ?? []
        if let lang = model.subtitleLanguage {
            subtitle = subtitles.first { $0.language == lang && !$0.forced } ?? subtitles.first { $0.language == lang }
        }
        if item.kind == "episode", let show = item.show {
            if model.videos == nil { await model.loadVideos() }
            following = model.videos?.show(ShowRef(library: item.library, name: show))?.after(item) ?? []
        }
    }
}
