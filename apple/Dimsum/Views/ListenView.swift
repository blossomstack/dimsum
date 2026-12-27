import SwiftUI

struct ListenView: View {
    @Environment(AppModel.self) private var model
    @State private var mode = Mode.albums

    enum Mode: String, CaseIterable { case albums = "Albums", artists = "Artists" }

    var body: some View {
        NavigationStack {
            ScrollView {
                #if os(tvOS)
                if model.audio.current != nil {
                    NowPlayingCard().padding(.horizontal)
                }
                #endif
                Picker("Show", selection: $mode) {
                    ForEach(Mode.allCases, id: \.self) { Text($0.rawValue) }
                }
                .pickerStyle(.segmented)
                .padding(.horizontal)
                if let music = model.music {
                    switch mode {
                    case .albums: AlbumGrid(albums: music.albums)
                    case .artists: ArtistList(artists: music.artists)
                    }
                }
            }
            .overlay {
                if model.music == nil { ProgressView() }
                else if model.music?.albums.isEmpty == true { Text("No music yet").foregroundStyle(.secondary) }
            }
            .navigationTitle("Listen")
            .musicDestinations()
            .task { await model.loadMusic() }
            .refreshable { await model.loadMusic(force: true) }
        }
    }
}

extension View {
    func musicDestinations() -> some View {
        navigationDestination(for: Album.self) { AlbumView(album: $0) }
            .navigationDestination(for: Artist.self) { ArtistView(artist: $0) }
    }
}

struct AlbumGrid: View {
    let albums: [Album]
    var showArtist = true

    var body: some View {
        LazyVGrid(columns: [GridItem(.adaptive(minimum: cardWidth * 0.8), spacing: gridSpacing)], spacing: gridSpacing) {
            ForEach(albums) { AlbumCard(album: $0, showArtist: showArtist) }
        }
        .padding()
    }
}

struct AlbumCard: View {
    @Environment(AppModel.self) private var model
    let album: Album
    var showArtist = true

    var body: some View {
        NavigationLink(value: album) {
            VStack(alignment: .leading, spacing: 6) {
                Artwork(url: model.image(album.tracks[0]), aspect: 1, symbol: "music.note")
                Text(album.title).font(.headline).lineLimit(2)
                if showArtist {
                    Text(album.artist).font(.caption).foregroundStyle(.secondary).lineLimit(1)
                }
            }
        }
        .cardButtonStyle()
    }
}

struct ArtistList: View {
    @Environment(AppModel.self) private var model
    let artists: [Artist]

    var body: some View {
        LazyVStack(spacing: 0) {
            ForEach(artists) { artist in
                NavigationLink(value: artist) {
                    HStack(spacing: 12) {
                        Artwork(url: model.image(artist.albums[0].tracks[0]), aspect: 1, symbol: "music.mic")
                            .frame(width: 52)
                            .clipShape(Circle())
                        VStack(alignment: .leading) {
                            Text(artist.name).font(.headline)
                            Text(artist.albums.count == 1 ? "1 album" : "\(artist.albums.count) albums")
                                .font(.caption).foregroundStyle(.secondary)
                        }
                        Spacer()
                        Image(systemName: "chevron.right").foregroundStyle(.tertiary)
                    }
                    .padding(.horizontal)
                    .padding(.vertical, 8)
                    .contentShape(Rectangle())
                }
                .rowButtonStyle()
            }
        }
        .padding(.vertical)
    }
}

/// Play and Shuffle, side by side.
struct PlayShuffleButtons: View {
    @Environment(AppModel.self) private var model
    let tracks: [Item]

    var body: some View {
        HStack {
            Button {
                if let api = model.api { model.audio.play(tracks, from: 0, api: api) }
            } label: { Label("Play", systemImage: "play.fill").frame(maxWidth: .infinity) }
            Button {
                if let api = model.api { model.audio.shuffle(tracks, api: api) }
            } label: { Label("Shuffle", systemImage: "shuffle").frame(maxWidth: .infinity) }
        }
        .buttonStyle(.bordered)
        .controlSize(.large)
    }
}

struct ArtistView: View {
    let artist: Artist

    var body: some View {
        ScrollView {
            PlayShuffleButtons(tracks: artist.tracks).padding(.horizontal)
            AlbumGrid(albums: artist.albums, showArtist: false)
        }
        .navigationTitle(artist.name)
    }
}

struct AlbumView: View {
    @Environment(AppModel.self) private var model
    let album: Album

    var body: some View {
        #if os(tvOS)
        // Not a List: a row holding the artist link would take focus as one cell, hiding Play.
        ScrollView {
            VStack(alignment: .leading, spacing: 12) {
                header
                ForEach(Array(album.tracks.enumerated()), id: \.element.id) { i, track in row(i, track) }
            }
            .padding()
        }
        #else
        List {
            Section {
                ForEach(Array(album.tracks.enumerated()), id: \.element.id) { i, track in row(i, track) }
            } header: {
                header.textCase(nil)
            }
        }
        .navigationTitle(album.title)
        .navigationBarTitleDisplayMode(.inline)
        #endif
    }

    private func row(_ i: Int, _ track: Item) -> some View {
        Button {
            if let api = model.api { model.audio.play(album.tracks, from: i, api: api) }
        } label: {
            HStack {
                Text(track.track.map(String.init) ?? "").frame(width: 32, alignment: .trailing).foregroundStyle(.secondary)
                Text(track.title)
                    .fontWeight(model.audio.current?.id == track.id ? .bold : .regular)
                    .foregroundStyle(model.audio.current?.id == track.id ? AnyShapeStyle(.tint) : AnyShapeStyle(.primary))
                Spacer()
                Text(track.durationText).foregroundStyle(.secondary)
            }
            .contentShape(Rectangle())
        }
        .rowButtonStyle()
    }

    private var header: some View {
        VStack(spacing: 16) {
            HStack(spacing: 20) {
                Artwork(url: model.image(album.tracks[0]), aspect: 1, symbol: "music.note").frame(width: cardWidth)
                VStack(alignment: .leading, spacing: 4) {
                    Text(album.title).font(.title2.bold()).foregroundStyle(Color.primary)
                    NavigationLink(value: model.music?.artists.first { $0.name == album.artist }) {
                        Text(album.artist).foregroundStyle(.tint)
                    }
                    .disabled(model.music == nil)
                    Text("\(album.tracks.count) songs · \(Item.clock(album.tracks.reduce(0) { $0 + $1.duration }))")
                        .font(.caption).foregroundStyle(.secondary)
                }
                Spacer(minLength: 0)
            }
            PlayShuffleButtons(tracks: album.tracks)
        }
        .padding(.bottom)
    }
}

/// The current track with play/pause and skip, above the iPhone's tab bar. Tap for the full screen.
struct NowPlayingCard: View {
    @Environment(AppModel.self) private var model
    @State private var expanded = false

    var body: some View {
        let audio = model.audio
        if let track = audio.current, let api = model.api {
            HStack(spacing: 16) {
                Button { expanded = true } label: {
                    HStack(spacing: 16) {
                        Artwork(url: api.image(track), aspect: 1, symbol: "music.note").frame(width: 48)
                        VStack(alignment: .leading) {
                            Text(track.title).font(.headline).lineLimit(1)
                            Text(track.artist ?? "").font(.caption).foregroundStyle(.secondary).lineLimit(1)
                        }
                        Spacer()
                    }
                    .contentShape(Rectangle())
                }
                Button { audio.toggle() } label: { Image(systemName: audio.isPlaying ? "pause.fill" : "play.fill").font(.title3) }
                Button { audio.next() } label: { Image(systemName: "forward.fill").font(.title3) }
            }
            .buttonStyle(.plain)
            .padding(10)
            .background(.regularMaterial, in: RoundedRectangle(cornerRadius: 16))
            .sheet(isPresented: $expanded) { NowPlayingView() }
        }
    }
}

/// Big artwork, a scrubber, controls and what plays next.
struct NowPlayingView: View {
    @Environment(AppModel.self) private var model
    @State private var scrubbing: Double?

    var body: some View {
        let audio = model.audio
        NavigationStack {
            List {
                if let track = audio.current, let api = model.api {
                    Section {
                        VStack(spacing: 16) {
                            Artwork(url: api.image(track), aspect: 1, symbol: "music.note")
                                .frame(maxWidth: 320)
                                .shadow(radius: 12, y: 6)
                            VStack(spacing: 4) {
                                Text(track.title).font(.title3.bold()).multilineTextAlignment(.center)
                                Text(track.context ?? "").foregroundStyle(.secondary).multilineTextAlignment(.center)
                            }
                            #if os(iOS)
                            VStack(spacing: 2) {
                                Slider(value: Binding(get: { scrubbing ?? audio.elapsed }, set: { scrubbing = $0 }),
                                       in: 0...max(track.duration, 1)) { editing in
                                    if !editing, let s = scrubbing { audio.seek(to: s); scrubbing = nil }
                                }
                                HStack {
                                    Text(Item.clock(scrubbing ?? audio.elapsed))
                                    Spacer()
                                    Text("-" + Item.clock(max(track.duration - (scrubbing ?? audio.elapsed), 0)))
                                }
                                .font(.caption.monospacedDigit()).foregroundStyle(.secondary)
                            }
                            #endif
                            HStack(spacing: 44) {
                                Button { audio.toggleShuffle() } label: {
                                    Image(systemName: "shuffle").foregroundStyle(audio.shuffled ? AnyShapeStyle(.tint) : AnyShapeStyle(.secondary))
                                }
                                Button { audio.previous() } label: { Image(systemName: "backward.fill") }
                                Button { audio.toggle() } label: { Image(systemName: audio.isPlaying ? "pause.circle.fill" : "play.circle.fill").font(.system(size: 56)).foregroundStyle(.tint) }
                                Button { audio.next() } label: { Image(systemName: "forward.fill") }
                                Color.clear.frame(width: 20, height: 1)
                            }
                            .font(.title2)
                            .buttonStyle(.plain)
                        }
                        .frame(maxWidth: .infinity)
                        .listRowBackground(Color.clear)
                    }
                    if !audio.upNext.isEmpty {
                        Section("Up Next") {
                            ForEach(Array(audio.upNext.enumerated()), id: \.offset) { offset, next in
                                Button { audio.jump(to: audio.index + 1 + offset) } label: {
                                    HStack(spacing: 12) {
                                        Artwork(url: api.image(next), aspect: 1, symbol: "music.note").frame(width: 40)
                                        VStack(alignment: .leading) {
                                            Text(next.title).lineLimit(1)
                                            Text(next.artist ?? "").font(.caption).foregroundStyle(.secondary).lineLimit(1)
                                        }
                                        Spacer()
                                        Text(next.durationText).font(.caption).foregroundStyle(.secondary)
                                    }
                                    .contentShape(Rectangle())
                                }
                                .buttonStyle(.plain)
                            }
                        }
                    }
                } else {
                    Text("Nothing playing").foregroundStyle(.secondary)
                }
            }
            .navigationTitle("Now Playing")
            #if os(iOS)
            .navigationBarTitleDisplayMode(.inline)
            #endif
        }
        .presentationDragIndicator(.visible)
    }
}
