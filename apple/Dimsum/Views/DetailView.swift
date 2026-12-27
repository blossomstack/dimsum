import SwiftUI

/// A film or episode: picture, Play or Resume, sound and subtitles, watched.
struct ItemDetailView: View {
    @Environment(AppModel.self) private var model
    @State var item: Item
    @State private var audioTracks: [AudioTrack] = []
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
            #if os(tvOS)
            // Side by side, so Play is on screen for the remote to reach.
            HStack(alignment: .top, spacing: 60) {
                artwork.frame(width: 760)
                VStack(alignment: .leading, spacing: 28) { details }
                    .frame(maxWidth: 840, alignment: .leading)
            }
            .padding()
            #else
            VStack(alignment: .leading, spacing: 16) {
                artwork
                details
            }
            .padding()
            #endif
        }
        .navigationTitle(item.kind == "episode" ? (item.subtitle ?? "") : "")
        #if os(iOS)
        .navigationBarTitleDisplayMode(.inline)
        #endif
        .modifier(VideoLauncher(request: $playing))
        .task { await loadOptions() }
        .task(id: model.progressVersion) { await refresh() }
    }

    private var artwork: some View {
        Artwork(url: model.image(item))
            .overlay(alignment: .bottom) { ProgressStripe(item: item) }
    }

    @ViewBuilder private var details: some View {
        VStack(alignment: .leading, spacing: 4) {
            if item.kind == "episode", let show = item.show {
                Text(show).font(.headline).foregroundStyle(.secondary)
            }
            Text(item.title).font(.title.bold())
            Text(facts).font(.subheadline).foregroundStyle(.secondary)
        }
        playButtons
        options
        Button {
            toggleWatched()
        } label: {
            Label(item.watched ? "Mark as Unwatched" : "Mark as Watched",
                  systemImage: item.watched ? "checkmark.circle.fill" : "checkmark.circle")
        }
        if item.kind != "episode" {
            FavoriteButton(favorite: item.favorite, item: item, labelled: true)
        }
        if let next = following.first {
            VStack(alignment: .leading, spacing: 8) {
                Text("Next Episode").font(.headline)
                NavigationLink(value: next) {
                    HStack(spacing: 12) {
                        Artwork(url: model.image(next)).frame(width: cardWidth * 0.8)
                        VStack(alignment: .leading) {
                            Text(next.title).font(.subheadline.bold()).lineLimit(2)
                            Text(next.subtitle ?? "").font(.caption).foregroundStyle(.secondary)
                        }
                        Spacer()
                    }
                    .contentShape(Rectangle())
                }
                .rowButtonStyle()
            }
            .padding(.top, 8)
        }
    }

    private var facts: String {
        var parts: [String] = []
        if item.kind == "episode", let s = item.subtitle { parts.append(s) }
        if item.kind != "episode", let y = item.year { parts.append(String(y)) }
        parts.append(item.durationText)
        if item.watched { parts.append("Watched") }
        else if item.position > 0 { parts.append("\(Item.clock(item.duration - item.position)) left") }
        return parts.joined(separator: " · ")
    }

    @ViewBuilder private var playButtons: some View {
        if item.position > 0 {
            HStack {
                Button { play(from: item.position) } label: {
                    Label("Resume", systemImage: "play.fill").frame(maxWidth: .infinity)
                }
                .buttonStyle(.borderedProminent)
                Button { play(from: 0) } label: {
                    Label("From Start", systemImage: "arrow.counterclockwise").frame(maxWidth: .infinity)
                }
                .buttonStyle(.bordered)
            }
            .controlSize(.large)
        } else {
            Button { play(from: 0) } label: {
                Label("Play", systemImage: "play.fill").frame(maxWidth: .infinity)
            }
            .buttonStyle(.borderedProminent)
            .controlSize(.large)
        }
    }

    @ViewBuilder private var options: some View {
        if audioTracks.count > 1 || !subtitles.isEmpty {
            VStack(spacing: 0) {
                if audioTracks.count > 1 {
                    Picker(selection: $audio) {
                        ForEach(audioTracks) { Text($0.label).tag(Optional($0.index)) }
                    } label: {
                        Label("Audio", systemImage: "speaker.wave.2")
                    }
                    .pickerStyle(.navigationLink)
                    .padding(.vertical, 10)
                }
                if audioTracks.count > 1 && !subtitles.isEmpty { Divider() }
                if !subtitles.isEmpty {
                    Picker(selection: $subtitle) {
                        Text("Off").tag(Subtitle?.none)
                        ForEach(subtitles) { Text($0.label).tag(Optional($0)) }
                    } label: {
                        Label("Subtitles", systemImage: "captions.bubble")
                    }
                    .pickerStyle(.navigationLink)
                    .padding(.vertical, 10)
                    .onChange(of: subtitle) { _, new in model.subtitleLanguage = new?.language }
                }
            }
            .padding(.horizontal)
            .background(.quaternary.opacity(0.5), in: RoundedRectangle(cornerRadius: 12))
        }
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
        }
        subtitles = (try? await api.subtitles(item)) ?? []
        if let lang = model.subtitleLanguage {
            subtitle = subtitles.first { $0.language == lang && !$0.forced } ?? subtitles.first { $0.language == lang }
        }
        if item.kind == "episode", let show = item.show,
           let lib = model.libraries.first(where: { $0.name == item.library }),
           let all = try? await api.items(in: lib) {
            let eps = all.filter { $0.show == show }
                .sorted { ($0.season ?? 0, $0.episode ?? 0, $0.title) < ($1.season ?? 0, $1.episode ?? 0, $1.title) }
            if let i = eps.firstIndex(where: { $0.id == item.id }) { following = Array(eps[(i + 1)...]) }
        }
    }
}
