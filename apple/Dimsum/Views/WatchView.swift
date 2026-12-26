import SwiftUI

#if os(tvOS)
let cardWidth: CGFloat = 360
let gridSpacing: CGFloat = 40
#else
let cardWidth: CGFloat = 150
let gridSpacing: CGFloat = 16
#endif

extension View {
    /// tvOS lifts focused cards; iOS keeps them flat.
    @ViewBuilder func cardButtonStyle() -> some View {
        #if os(tvOS)
        buttonStyle(.card)
        #else
        buttonStyle(.plain)
        #endif
    }
}

struct WatchView: View {
    let libraries: [Library]

    var body: some View {
        NavigationStack {
            Group {
                if libraries.count == 1, let only = libraries.first {
                    VideoLibraryView(library: only)
                } else {
                    List(libraries) { lib in
                        NavigationLink(value: lib) {
                            Label("\(lib.name) (\(lib.count))", systemImage: lib.kind == .shows ? "tv" : "film")
                        }
                    }
                    .navigationTitle("Watch")
                }
            }
            .navigationDestination(for: Library.self) { VideoLibraryView(library: $0) }
        }
    }
}

/// Plays an item in the full-screen player, asking the server for the URL first.
struct VideoLauncher: ViewModifier {
    @Environment(AppModel.self) private var model
    @Binding var request: Item?
    @State private var target: VideoTarget?
    @State private var error: String?

    func body(content: Content) -> some View {
        content
            .onChange(of: request) { _, item in
                guard let item, let api = model.api else { return }
                model.audio.pause()
                Task {
                    do { target = VideoTarget(item: item, url: try await api.play(item)) }
                    catch { self.error = error.localizedDescription }
                    request = nil
                }
            }
            .fullScreenCover(item: $target) { VideoPlayerView(target: $0).ignoresSafeArea() }
            .alert("Can't play this", isPresented: Binding(get: { error != nil }, set: { if !$0 { error = nil } })) {
                Button("OK") {}
            } message: { Text(error ?? "") }
    }
}

struct VideoLibraryView: View {
    @Environment(AppModel.self) private var model
    let library: Library
    @State private var items: [Item] = []
    @State private var loading = true
    @State private var playing: Item?

    var body: some View {
        ScrollView {
            if library.kind == .shows {
                grid(shows) { show in
                    NavigationLink(value: ShowRef(name: show.key, episodes: show.value)) {
                        card(show.value[0], title: show.key, subtitle: "\(show.value.count) episodes")
                    }
                    .cardButtonStyle()
                }
            } else {
                grid(items.map { ($0.title, $0) }) { pair in
                    Button { playing = pair.1 } label: { card(pair.1, title: pair.1.title, subtitle: pair.1.subtitle) }
                        .cardButtonStyle()
                }
            }
        }
        .overlay { if loading { ProgressView() } else if items.isEmpty { Text("Nothing here yet").foregroundStyle(.secondary) } }
        .navigationTitle(library.name)
        .navigationDestination(for: ShowRef.self) { ShowView(show: $0) }
        .modifier(VideoLauncher(request: $playing))
        .task { await load() }
        .refreshable { await load() }
    }

    private var shows: [(key: String, value: [Item])] {
        Dictionary(grouping: items, by: { $0.show ?? "Other" })
            .sorted { $0.key.localizedStandardCompare($1.key) == .orderedAscending }
    }

    private func grid<T, V: View>(_ data: [T], @ViewBuilder cell: @escaping (T) -> V) -> some View {
        LazyVGrid(columns: [GridItem(.adaptive(minimum: cardWidth), spacing: gridSpacing)], spacing: gridSpacing) {
            ForEach(Array(data.enumerated()), id: \.offset) { cell($0.element) }
        }
        .padding()
    }

    private func card(_ item: Item, title: String, subtitle: String?) -> some View {
        VStack(alignment: .leading, spacing: 6) {
            Artwork(url: model.api!.image(item))
            Text(title).font(.headline).lineLimit(2)
            if let subtitle { Text(subtitle).font(.caption).foregroundStyle(.secondary) }
        }
    }

    private func load() async {
        guard let api = model.api else { return }
        items = (try? await api.items(in: library)) ?? items
        loading = false
    }
}

struct ShowRef: Hashable {
    let name: String
    let episodes: [Item]
}

struct ShowView: View {
    @Environment(AppModel.self) private var model
    let show: ShowRef
    @State private var playing: Item?

    var body: some View {
        List {
            ForEach(seasons, id: \.self) { season in
                Section(season.map { "Season \($0)" } ?? "Episodes") {
                    ForEach(show.episodes.filter { $0.season == season }) { ep in
                        Button { playing = ep } label: {
                            HStack(spacing: 16) {
                                Artwork(url: model.api!.image(ep)).frame(width: cardWidth * 0.8)
                                VStack(alignment: .leading) {
                                    Text(ep.episode.map { "\($0). \(ep.title)" } ?? ep.title).font(.headline)
                                    Text(ep.durationText).font(.caption).foregroundStyle(.secondary)
                                }
                            }
                        }
                    }
                }
            }
        }
        .navigationTitle(show.name)
        .modifier(VideoLauncher(request: $playing))
    }

    private var seasons: [Int?] {
        Array(Set(show.episodes.map(\.season))).sorted { ($0 ?? 0) < ($1 ?? 0) }
    }
}
