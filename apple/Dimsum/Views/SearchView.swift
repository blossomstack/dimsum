import SwiftUI

/// One box across every library. Results come back as the same shelves as everywhere else:
/// shows and films as frames, albums as covers, artists as portraits, songs as rows.
struct SearchView: View {
    @Environment(AppModel.self) private var model
    @State private var query = ""
    @State private var results: [Item] = []
    @State private var channels: [IptvChannel] = []
    @State private var livePlaying: LivePlayRequest?
    @State private var searching = false

    var body: some View {
        NavigationStack {
            ScrollView {
                VStack(alignment: .leading, spacing: DS.shelfGap * 0.8) {
                    if !shows.isEmpty {
                        Shelf(title: "Shows") {
                            ForEach(shows) { EntryCard(entry: .show($0)) }
                        }
                    }
                    let films = results.filter { $0.isVideo && $0.kind != "episode" }
                    if !films.isEmpty {
                        Shelf(title: "Movies") { ForEach(films) { EntryCard(entry: .film($0)) } }
                    }
                    let episodes = results.filter { $0.kind == "episode" }
                    if !episodes.isEmpty {
                        Shelf(title: "Episodes") {
                            ForEach(episodes) { ep in
                                NavigationLink(value: ep) {
                                    LandscapeCard(url: model.still(ep), eyebrow: [ep.show, ep.episodeCode].compactMap { $0 }.joined(separator: " · "),
                                                  title: ep.title, subtitle: ep.timeText, progress: ep.progress, watched: ep.watched)
                                }
                                .lockupButton()
                            }
                        }
                    }
                    if !channels.isEmpty {
                        Shelf(title: "Live TV") {
                            ForEach(channels) { channel in
                                Button { livePlaying = LivePlayRequest(channel: channel) } label: {
                                    ChannelCard(channel: channel, width: DS.landscape)
                                }
                                .lockupButton()
                                .accessibilityIdentifier("channel:\(channel.name)")
                                .contextMenu {
                                    Button { livePlaying = LivePlayRequest(channel: channel) } label: {
                                        Label("Watch Live", systemImage: "play.fill")
                                    }
                                    Button { model.toggleIptvFavorite(channel) } label: {
                                        Label(
                                            channel.favorite ? "Remove from Favorites" : "Add to Favorites",
                                            systemImage: channel.favorite ? "heart.slash" : "heart"
                                        )
                                    }
                                }
                            }
                        }
                    }
                    if !artists.isEmpty {
                        Shelf(title: "Artists") {
                            ForEach(artists) { a in
                                NavigationLink(value: a) { CircleCard(url: model.image(a.albums[0].cover), title: a.name) }
                                    .lockupButton()
                            }
                        }
                    }
                    if !albums.isEmpty {
                        Shelf(title: "Albums") { ForEach(albums) { AlbumCard(album: $0).frame(width: DS.square) } }
                    }
                    let songs = results.filter { $0.kind == "track" }
                    if !songs.isEmpty {
                        VStack(alignment: .leading, spacing: DS.headerGap) {
                            SectionHeader(title: "Songs")
                            ForEach(songs) { song in
                                let current = model.audio.current?.id == song.id
                                Button { play(song) } label: { songRow(song) }
                                    .buttonStyle(RowButtonStyle())
                                    .accessibilityValue(current ? (model.audio.isPlaying ? "Playing" : "Paused") : "")
                                    .trackActions(song, swipe: true)
                            }
                        }
                        .pageMargins()
                        .tvFocusSection()
                    }
                }
                .padding(.vertical, DS.headerGap)
            }
            .overlay {
                if searching && results.isEmpty && channels.isEmpty { ProgressView() }
                else if query.isEmpty {
                    EmptyState(
                        title: "Search your library",
                        message: model.hasLiveTV
                            ? "Films, shows, live channels, episodes, artists, albums and songs."
                            : "Films, shows, episodes, artists, albums and songs.",
                        symbol: "magnifyingglass"
                    )
                } else if !searching && results.isEmpty && channels.isEmpty && artists.isEmpty && albums.isEmpty {
                    ContentUnavailableView.search(text: query)
                }
            }
            .canvas()
            .miniPlayerClearance()
            .pageTitle("Search")
            .profileToolbarButton()
            .searchable(text: $query, prompt: model.hasLiveTV ? "Films, shows, live TV, music" : "Films, shows, music")
            .autocorrectionDisabled()
            .task(id: query) { await search() }
            .videoDestinations()
            .musicDestinations()
            .modifier(LiveVideoLauncher(request: $livePlaying))
        }
    }

    private func songRow(_ song: Item) -> some View {
        let current = model.audio.current?.id == song.id
        return HStack(spacing: 16) {
            ArtView(url: model.cover(song), aspect: 1, title: song.album ?? song.title, symbol: "music.note")
                .frame(width: songArt)
                .overlay {
                    if current {
                        Color.black.opacity(0.55)
                            .clipShape(RoundedRectangle(cornerRadius: DS.radius, style: .continuous))
                        TrackPlayingIndicator(isPlaying: model.audio.isPlaying)
                    }
                }
            VStack(alignment: .leading, spacing: 2) {
                Text(song.title)
                    .fontWeight(current ? .bold : .regular)
                    .foregroundStyle(current ? AnyShapeStyle(DS.Color.accent) : AnyShapeStyle(.primary))
                    .lineLimit(1)
                Text([song.artist, song.album].compactMap { $0 }.joined(separator: " · ")).font(DS.Font.cardSubtitle).opacity(0.6).lineLimit(1)
            }
            Spacer()
            FavoriteMark(favorite: song.favorite)
            Text(song.durationText).opacity(0.5).monospacedDigit()
        }
    }

    #if os(tvOS)
    private let songArt: CGFloat = 64
    #else
    private let songArt: CGFloat = 40
    #endif

    /// Shows whose name matches, as whole shows rather than their episodes.
    private var shows: [Show] {
        var seen = Set<ShowRef>()
        return results.compactMap { item in
            guard item.kind == "episode", let show = item.show, show.localizedCaseInsensitiveContains(query) else { return nil }
            let ref = ShowRef(library: item.library, name: show)
            guard seen.insert(ref).inserted else { return nil }
            return model.videos?.show(ref) ?? Show(ref: ref, episodes: results.filter { $0.show == show && $0.library == item.library })
        }
    }

    private var artists: [Artist] {
        guard !query.isEmpty else { return [] }
        return model.music?.artists.filter { $0.name.localizedCaseInsensitiveContains(query) } ?? []
    }

    private var albums: [Album] {
        guard !query.isEmpty else { return [] }
        return model.music?.albums.filter { $0.title.localizedCaseInsensitiveContains(query) } ?? []
    }

    private func play(_ song: Item) {
        guard let api = model.api else { return }
        if model.audio.current?.id == song.id {
            model.audio.toggle()
        } else if let album = model.music?.album(of: song), let i = album.tracks.firstIndex(of: song) {
            model.audio.play(album.tracks, from: i, api: api)
        } else {
            model.audio.play([song], from: 0, api: api)
        }
    }

    private func search() async {
        let q = query.trimmingCharacters(in: .whitespaces)
        guard !q.isEmpty, let api = model.api else { results = []; channels = []; return }
        searching = true
        defer { searching = false }
        try? await Task.sleep(for: .milliseconds(250))
        guard !Task.isCancelled else { return }
        async let foundItems = try? api.search(q)
        async let foundChannels: [IptvChannel] = model.hasLiveTV ? ((try? await api.iptvChannels(query: q)) ?? []) : []
        let (items, live) = await (foundItems, foundChannels)
        if !Task.isCancelled {
            if let items { results = items }
            channels = live
        }
        await model.loadMusic()
        if model.videos == nil { await model.loadVideos() }
    }
}
