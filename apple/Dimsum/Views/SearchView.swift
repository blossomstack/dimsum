import SwiftUI

/// One box across every library: films, episodes, shows, artists, albums and songs.
struct SearchView: View {
    @Environment(AppModel.self) private var model
    @State private var query = ""
    @State private var results: [Item] = []
    @State private var searching = false

    var body: some View {
        NavigationStack {
            List {
                if !shows.isEmpty {
                    Section("Shows") {
                        ForEach(shows, id: \.self) { show in
                            NavigationLink(value: show) { Label(show.name, systemImage: "tv") }
                        }
                    }
                }
                section("Films", results.filter { $0.kind == "movie" })
                section("Episodes", results.filter { $0.kind == "episode" })
                if !artists.isEmpty {
                    Section("Artists") {
                        ForEach(artists) { a in NavigationLink(value: a) { Label(a.name, systemImage: "music.mic") } }
                    }
                }
                if !albums.isEmpty {
                    Section("Albums") {
                        ForEach(albums) { a in
                            NavigationLink(value: a) { Label("\(a.title) · \(a.artist)", systemImage: "square.stack") }
                        }
                    }
                }
                let songs = results.filter { $0.kind == "track" }
                if !songs.isEmpty {
                    Section("Songs") {
                        ForEach(songs) { song in
                            Button { play(song) } label: { row(song, symbol: "music.note") }
                                .buttonStyle(.plain)
                                .trackActions(song, swipe: true)
                        }
                    }
                }
            }
            .overlay {
                if searching && results.isEmpty { ProgressView() }
                else if query.isEmpty { ContentUnavailableView("Search your library", systemImage: "magnifyingglass") }
                else if !searching && results.isEmpty && artists.isEmpty && albums.isEmpty { ContentUnavailableView.search(text: query) }
            }
            .navigationTitle("Search")
            .searchable(text: $query, prompt: "Films, shows, music")
            .autocorrectionDisabled()
            .task(id: query) { await search() }
            .videoDestinations()
            .musicDestinations()
        }
    }

    @ViewBuilder private func section(_ title: String, _ items: [Item]) -> some View {
        if !items.isEmpty {
            Section(title) {
                ForEach(items) { item in
                    NavigationLink(value: item) { row(item, symbol: "film") }
                }
            }
        }
    }

    private func row(_ item: Item, symbol: String) -> some View {
        HStack(spacing: 12) {
            Artwork(url: model.image(item), aspect: item.isVideo ? 16 / 9 : 1, symbol: symbol)
                .frame(width: item.isVideo ? 80 : 44)
            VStack(alignment: .leading) {
                Text(item.title).lineLimit(1)
                if let c = item.context, !c.isEmpty { Text(c).font(.caption).foregroundStyle(.secondary).lineLimit(1) }
            }
        }
    }

    private var shows: [ShowRef] {
        var seen = Set<ShowRef>()
        return results.compactMap { item in
            guard item.kind == "episode", let show = item.show,
                  show.localizedCaseInsensitiveContains(query) else { return nil }
            let ref = ShowRef(library: item.library, name: show)
            return seen.insert(ref).inserted ? ref : nil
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
        if let album = model.music?.album(of: song), let i = album.tracks.firstIndex(of: song) {
            model.audio.play(album.tracks, from: i, api: api)
        } else {
            model.audio.play([song], from: 0, api: api)
        }
    }

    private func search() async {
        let q = query.trimmingCharacters(in: .whitespaces)
        guard !q.isEmpty, let api = model.api else { results = []; return }
        searching = true
        defer { searching = false }
        try? await Task.sleep(for: .milliseconds(250))
        guard !Task.isCancelled else { return }
        if let found = try? await api.search(q), !Task.isCancelled { results = found }
        await model.loadMusic()
    }
}
