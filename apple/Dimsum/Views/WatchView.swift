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

extension View {
    /// Rows that are buttons: tvOS keeps its own button, which shows focus; iOS draws them flat.
    @ViewBuilder func rowButtonStyle() -> some View {
        #if os(tvOS)
        self
        #else
        buttonStyle(.plain)
        #endif
    }
}

struct ShowRef: Hashable {
    let library: String
    let name: String
}

extension View {
    /// Where video items, shows and libraries lead, for any stack showing them.
    func videoDestinations() -> some View {
        navigationDestination(for: Item.self) { ItemDetailView(item: $0) }
            .navigationDestination(for: ShowRef.self) { ShowView(show: $0) }
            .navigationDestination(for: Library.self) { VideoLibraryView(library: $0) }
    }
}

struct WatchView: View {
    @Environment(AppModel.self) private var model
    let libraries: [Library]
    @State private var resume: [Item] = []
    /// Bumped each time Watch shows again: a card added while a page covered it had its picture load cancelled.
    @State private var visits = 0

    var body: some View {
        NavigationStack {
            ScrollView {
                VStack(alignment: .leading, spacing: 24) {
                    if !resume.isEmpty {
                        Text("Continue Watching").font(.title2.bold()).padding(.horizontal)
                        ScrollView(.horizontal, showsIndicators: false) {
                            LazyHStack(alignment: .top, spacing: gridSpacing) {
                                ForEach(resume) { item in
                                    NavigationLink(value: item) {
                                        VideoCard(item: item, title: item.show ?? item.title, subtitle: item.show == nil ? item.year.map(String.init) : "\(item.subtitle ?? "") · \(item.title)")
                                            .frame(width: cardWidth * 1.4)
                                    }
                                    .cardButtonStyle()
                                }
                            }
                            .padding(.horizontal)
                        }
                    }
                    FavoriteVideos().id(visits)
                    if libraries.count == 1, let only = libraries.first {
                        VideoGrid(library: only)
                    } else {
                        Text("Folders").font(.title2.bold()).padding(.horizontal)
                        VStack(spacing: 0) {
                            ForEach(libraries) { lib in
                                NavigationLink(value: lib) {
                                    HStack {
                                        Label(lib.name, systemImage: "folder")
                                        Spacer()
                                        Text("\(lib.videos)").foregroundStyle(.secondary)
                                        Image(systemName: "chevron.right").foregroundStyle(.tertiary)
                                    }
                                    .padding()
                                    .contentShape(Rectangle())
                                }
                                .rowButtonStyle()
                                #if !os(tvOS)
                                Divider().padding(.leading)
                                #endif
                            }
                        }
                    }
                }
                .padding(.vertical)
            }
            .navigationTitle(libraries.count == 1 ? libraries[0].name : "Watch")
            .onAppear { visits += 1 }
            .videoDestinations()
            .task(id: model.progressVersion) { await load() }
            .refreshable { await load() }
        }
    }

    private func load() async {
        guard let api = model.api else { return }
        resume = (try? await api.continueWatching()) ?? resume
        await model.loadFavorites()
    }
}

/// Favorite films and shows, newest first, in a row.
struct FavoriteVideos: View {
    @Environment(AppModel.self) private var model

    private enum Entry: Identifiable {
        case film(Item)
        case show(ShowRef, Int?)
        var id: String {
            switch self {
            case .film(let item): "film:\(item.id)"
            case .show(let ref, _): "show:\(ref.library)/\(ref.name)"
            }
        }
        var favorite: Favorite {
            switch self {
            case .film(let item): item.favorite
            case .show(let ref, _): ref.favorite
            }
        }
    }

    var body: some View {
        let favorites = model.favorites
        let entries = (favorites.items("movie").map(Entry.film) + favorites.shows.map { Entry.show($0.show, $0.cover) })
            .sorted { (favorites.rank($0.favorite) ?? .max) < (favorites.rank($1.favorite) ?? .max) }
        if !entries.isEmpty {
            Text("Favorites").font(.title2.bold()).padding(.horizontal)
            ScrollView(.horizontal, showsIndicators: false) {
                LazyHStack(alignment: .top, spacing: gridSpacing) {
                    ForEach(entries) { entry in
                        switch entry {
                        case .film(let item):
                            NavigationLink(value: item) {
                                VideoCard(item: item, title: item.title, subtitle: item.subtitle)
                                    .frame(width: cardWidth * 1.4)
                            }
                            .cardButtonStyle()
                        case .show(let ref, let cover):
                            NavigationLink(value: ref) {
                                VStack(alignment: .leading, spacing: 6) {
                                    Artwork(url: cover.map(model.image) ?? URL(string: "about:blank")!, symbol: "tv")
                                    Text(ref.name).font(.headline).lineLimit(2)
                                    Text("Show").font(.caption).foregroundStyle(.secondary)
                                }
                                .frame(width: cardWidth * 1.4)
                            }
                            .cardButtonStyle()
                        }
                    }
                }
                .padding(.horizontal)
            }
        }
    }
}

struct VideoLibraryView: View {
    let library: Library

    var body: some View {
        ScrollView { VideoGrid(library: library).padding(.vertical) }
            .navigationTitle(library.name)
    }
}

/// A library's films, or its shows, as a grid of cards.
struct VideoGrid: View {
    @Environment(AppModel.self) private var model
    let library: Library
    @State private var items: [Item] = []
    @State private var loading = true

    var body: some View {
        LazyVGrid(columns: [GridItem(.adaptive(minimum: cardWidth), spacing: gridSpacing)], spacing: gridSpacing) {
            ForEach(cards, id: \.id) { card in
                switch card {
                case .show(let name, let episodes):
                    NavigationLink(value: ShowRef(library: library.name, name: name)) {
                        let left = episodes.filter { !$0.watched }.count
                        VideoCard(item: episodes[0], title: name,
                                  subtitle: left == 0 ? "All watched" : "\(left) of \(episodes.count) to watch")
                    }
                    .cardButtonStyle()
                case .film(let item):
                    NavigationLink(value: item) { VideoCard(item: item, title: item.title, subtitle: item.subtitle) }
                        .cardButtonStyle()
                }
            }
        }
        .padding(.horizontal)
        .overlay {
            if loading { ProgressView() }
            else if cards.isEmpty { Text("Nothing here yet").foregroundStyle(.secondary).padding(.top, 80) }
        }
        .task(id: model.progressVersion) { await load() }
    }

    enum Card {
        case show(String, [Item])
        case film(Item)

        var id: String {
            switch self {
            case .show(let name, _): "show:" + name
            case .film(let item): "film:\(item.id)"
            }
        }

        var sortName: String {
            switch self {
            case .show(let name, _): name
            case .film(let item): item.title
            }
        }
    }

    /// Films, and one card per show, in a single alphabetical grid: a folder can hold both.
    private var cards: [Card] {
        let videos = items.filter(\.isVideo)
        let shows = Dictionary(grouping: videos.filter { $0.kind == "episode" }, by: { $0.show ?? "Unknown show" })
            .map { Card.show($0.key, $0.value) }
        let films = videos.filter { $0.kind != "episode" }.map(Card.film)
        return (shows + films).sorted { $0.sortName.localizedStandardCompare($1.sortName) == .orderedAscending }
    }

    private func load() async {
        guard let api = model.api else { return }
        items = (try? await api.items(in: library)) ?? items
        loading = false
    }
}

/// Picture, title and how far along it is.
struct VideoCard: View {
    @Environment(AppModel.self) private var model
    let item: Item
    let title: String
    let subtitle: String?

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            Artwork(url: model.image(item))
                .overlay(alignment: .bottom) { ProgressStripe(item: item) }
                .overlay(alignment: .topTrailing) { WatchedBadge(item: item) }
            Text(title).font(.headline).lineLimit(2)
            if let subtitle { Text(subtitle).font(.caption).foregroundStyle(.secondary).lineLimit(2) }
        }
    }
}

struct ProgressStripe: View {
    let item: Item

    var body: some View {
        if let p = item.progress {
            GeometryReader { geo in
                ZStack(alignment: .leading) {
                    Capsule().fill(.black.opacity(0.5))
                    Capsule().fill(.tint).frame(width: geo.size.width * p)
                }
            }
            .frame(height: 4)
            .padding(8)
        }
    }
}

struct WatchedBadge: View {
    let item: Item

    var body: some View {
        if item.watched {
            Image(systemName: "checkmark.circle.fill")
                .symbolRenderingMode(.palette)
                .foregroundStyle(.white, .tint)
                .font(.title3)
                .padding(6)
        }
    }
}

struct ShowView: View {
    @Environment(AppModel.self) private var model
    let show: ShowRef
    @State private var episodes: [Item] = []
    @State private var playing: PlayRequest?

    var body: some View {
        List {
            Section {
                if let next = upNext {
                    Button {
                        playing = PlayRequest(item: next, start: next.position, following: after(next))
                    } label: {
                        Label(next.position > 0 ? "Resume \(next.subtitle ?? next.title)" : "Play \(next.subtitle ?? next.title)", systemImage: "play.fill")
                            .font(.headline)
                            .frame(maxWidth: .infinity)
                    }
                    .buttonStyle(.borderedProminent)
                    .listRowBackground(Color.clear)
                    .listRowInsets(EdgeInsets())
                }
                FavoriteButton(favorite: show.favorite, cover: episodes.first?.id, labelled: true)
            }
            ForEach(seasons, id: \.self) { season in
                Section(season.map { "Season \($0)" } ?? "Episodes") {
                    ForEach(episodes.filter { $0.season == season }) { ep in
                        NavigationLink(value: ep) {
                            HStack(spacing: 16) {
                                Artwork(url: model.image(ep))
                                    .overlay(alignment: .bottom) { ProgressStripe(item: ep) }
                                    .frame(width: cardWidth * 0.8)
                                VStack(alignment: .leading, spacing: 4) {
                                    Text(ep.episode.map { "\($0). \(ep.title)" } ?? ep.title).font(.headline).lineLimit(2)
                                    HStack(spacing: 6) {
                                        if ep.watched { Image(systemName: "checkmark.circle.fill").foregroundStyle(.tint) }
                                        Text(ep.position > 0 ? "\(Item.clock(ep.duration - ep.position)) left" : ep.durationText)
                                    }
                                    .font(.caption).foregroundStyle(.secondary)
                                }
                            }
                        }
                    }
                }
            }
        }
        .navigationTitle(show.name)
        .modifier(VideoLauncher(request: $playing))
        .task(id: model.progressVersion) { await load() }
        .refreshable { await load() }
    }

    /// The episode stopped part-way, else the first unwatched one after the last watched.
    private var upNext: Item? {
        if let started = episodes.first(where: { $0.position > 0 }) { return started }
        let lastWatched = episodes.lastIndex(where: \.watched) ?? -1
        return episodes[(lastWatched + 1)...].first { !$0.watched } ?? episodes.first { !$0.watched }
    }

    private func after(_ ep: Item) -> [Item] {
        guard let i = episodes.firstIndex(of: ep) else { return [] }
        return Array(episodes[(i + 1)...])
    }

    private var seasons: [Int?] {
        Array(Set(episodes.map(\.season))).sorted { ($0 ?? 0) < ($1 ?? 0) }
    }

    private func load() async {
        guard let api = model.api, let lib = model.libraries.first(where: { $0.name == show.library }) else { return }
        let all = (try? await api.items(in: lib)) ?? []
        episodes = all.filter { ($0.show ?? "Other") == show.name }
            .sorted { ($0.season ?? 0, $0.episode ?? 0, $0.title) < ($1.season ?? 0, $1.episode ?? 0, $1.title) }
    }
}
