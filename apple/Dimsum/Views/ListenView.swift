import SwiftUI

struct Album: Hashable, Identifiable {
    let title: String
    let artist: String
    let tracks: [Item]
    var id: String { artist + "\u{1}" + title }
}

struct ListenView: View {
    @Environment(AppModel.self) private var model
    let libraries: [Library]
    @State private var albums: [Album] = []
    @State private var loading = true

    var body: some View {
        NavigationStack {
            ScrollView {
                #if os(tvOS)
                if model.audio.current != nil {
                    NowPlayingCard().padding(.horizontal)
                }
                #endif
                LazyVGrid(columns: [GridItem(.adaptive(minimum: cardWidth * 0.8), spacing: gridSpacing)], spacing: gridSpacing) {
                    ForEach(albums) { album in
                        NavigationLink(value: album) {
                            VStack(alignment: .leading, spacing: 6) {
                                Artwork(url: model.api!.image(album.tracks[0]), aspect: 1, symbol: "music.note")
                                Text(album.title).font(.headline).lineLimit(2)
                                Text(album.artist).font(.caption).foregroundStyle(.secondary).lineLimit(1)
                            }
                        }
                        .cardButtonStyle()
                    }
                }
                .padding()
            }
            .overlay { if loading { ProgressView() } else if albums.isEmpty { Text("No music yet").foregroundStyle(.secondary) } }
            .navigationTitle("Listen")
            .navigationDestination(for: Album.self) { AlbumView(album: $0) }
            .task { await load() }
            .refreshable { await load() }
        }
    }

    private func load() async {
        guard let api = model.api else { return }
        var tracks: [Item] = []
        for lib in libraries {
            tracks += (try? await api.items(in: lib)) ?? []
        }
        let grouped = Dictionary(grouping: tracks) { Album(title: $0.album ?? "Unknown Album", artist: $0.artist ?? "Unknown Artist", tracks: []).id }
        albums = grouped.values.map { group in
            let sorted = group.sorted { ($0.disc ?? 0, $0.track ?? 0, $0.title) < ($1.disc ?? 0, $1.track ?? 0, $1.title) }
            return Album(title: sorted[0].album ?? "Unknown Album", artist: sorted[0].artist ?? "Unknown Artist", tracks: sorted)
        }
        .sorted { a, b in
            let byArtist = a.artist.localizedStandardCompare(b.artist)
            return byArtist == .orderedSame ? a.title.localizedStandardCompare(b.title) == .orderedAscending : byArtist == .orderedAscending
        }
        loading = false
    }
}

struct AlbumView: View {
    @Environment(AppModel.self) private var model
    let album: Album

    var body: some View {
        List {
            Section {
                ForEach(Array(album.tracks.enumerated()), id: \.element.id) { i, track in
                    Button {
                        if let api = model.api { model.audio.play(album.tracks, from: i, api: api) }
                    } label: {
                        HStack {
                            Text(track.track.map(String.init) ?? "").frame(width: 40, alignment: .trailing).foregroundStyle(.secondary)
                            Text(track.title).fontWeight(model.audio.current?.id == track.id ? .bold : .regular)
                            Spacer()
                            Text(track.durationText).foregroundStyle(.secondary)
                        }
                    }
                }
            } header: {
                HStack(spacing: 20) {
                    Artwork(url: model.api!.image(album.tracks[0]), aspect: 1, symbol: "music.note").frame(width: cardWidth)
                    VStack(alignment: .leading) {
                        Text(album.title).font(.title2.bold())
                        Text(album.artist).foregroundStyle(.secondary)
                    }
                }
                .textCase(nil)
                .padding(.bottom)
            }
        }
        .navigationTitle(album.title)
    }
}

/// The current track with play/pause and skip, for the Listen screen and the iPhone's bottom bar.
struct NowPlayingCard: View {
    @Environment(AppModel.self) private var model

    var body: some View {
        let audio = model.audio
        if let track = audio.current, let api = model.api {
            HStack(spacing: 16) {
                Artwork(url: api.image(track), aspect: 1, symbol: "music.note").frame(width: 56)
                VStack(alignment: .leading) {
                    Text(track.title).font(.headline).lineLimit(1)
                    Text(track.artist ?? "").font(.caption).foregroundStyle(.secondary).lineLimit(1)
                }
                Spacer()
                Button { audio.previous() } label: { Image(systemName: "backward.fill") }
                Button { audio.toggle() } label: { Image(systemName: audio.isPlaying ? "pause.fill" : "play.fill") }
                Button { audio.next() } label: { Image(systemName: "forward.fill") }
            }
            .buttonStyle(.plain)
            .padding(12)
            .background(.regularMaterial, in: RoundedRectangle(cornerRadius: 16))
        }
    }
}
