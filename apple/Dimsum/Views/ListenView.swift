import SwiftUI

struct ListenView: View {
    @Environment(AppModel.self) private var model
    @State private var mode = Mode.albums

    enum Mode: String, CaseIterable { case albums = "Albums", artists = "Artists", favorites = "Favorites" }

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
                    case .favorites: FavoriteMusic(music: music)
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
            .refreshable {
                await model.loadMusic(force: true)
                await model.loadFavorites()
            }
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
            VStack(alignment: .leading, spacing: 4) {
                Artwork(url: model.image(album.cover), aspect: 1, symbol: "music.note")
                    .padding(.bottom, 2)
                Text(album.title).font(.headline).lineLimit(1)
                if showArtist {
                    Text(album.artist).font(.caption).foregroundStyle(.secondary).lineLimit(1)
                }
                if let year = album.year {
                    Text(String(year)).font(.caption).foregroundStyle(.tertiary)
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
                        Artwork(url: model.image(artist.albums[0].cover), aspect: 1, symbol: "music.mic")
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

/// Favorite albums, artists and songs, newest first, with Play and Shuffle for the songs.
struct FavoriteMusic: View {
    @Environment(AppModel.self) private var model
    let music: MusicCatalog

    var body: some View {
        let favorites = model.favorites
        let newest = { (a: Favorite, b: Favorite) in (favorites.rank(a) ?? .max) < (favorites.rank(b) ?? .max) }
        let albums = music.albums.filter { favorites.contains($0.favorite) }.sorted { newest($0.favorite, $1.favorite) }
        let artists = music.artists.filter { favorites.contains($0.favorite) }.sorted { newest($0.favorite, $1.favorite) }
        let songs = favorites.items("track")
        if albums.isEmpty && artists.isEmpty && songs.isEmpty {
            Text("No favorites yet. Tap the heart on an album, an artist or a song.")
                .foregroundStyle(.secondary)
                .multilineTextAlignment(.center)
                .padding(40)
        } else {
            VStack(alignment: .leading, spacing: 16) {
                if !albums.isEmpty {
                    Text("Albums").font(.title2.bold()).padding(.horizontal)
                    ScrollView(.horizontal, showsIndicators: false) {
                        LazyHStack(alignment: .top, spacing: gridSpacing) {
                            ForEach(albums) { AlbumCard(album: $0).frame(width: cardWidth) }
                        }
                        .padding(.horizontal)
                        #if os(tvOS)
                        .padding(.vertical, 30)
                        #endif
                    }
                }
                if !artists.isEmpty {
                    Text("Artists").font(.title2.bold()).padding(.horizontal)
                    ArtistList(artists: artists)
                }
                if !songs.isEmpty {
                    Text("Songs").font(.title2.bold()).padding(.horizontal)
                    PlayShuffleButtons(tracks: songs).padding(.horizontal)
                    VStack(spacing: 0) {
                        ForEach(Array(songs.enumerated()), id: \.element.id) { i, song in
                            SongRow(track: song) {
                                if let api = model.api { model.audio.play(songs, from: i, api: api) }
                            }
                        }
                    }
                    .padding(.horizontal)
                }
            }
            .padding(.vertical)
        }
    }
}

/// A song with its cover, artist and album; tapping it plays.
struct SongRow: View {
    @Environment(AppModel.self) private var model
    let track: Item
    let play: () -> Void

    var body: some View {
        let playing = model.audio.current?.id == track.id
        Button(action: play) {
            HStack(spacing: 12) {
                Artwork(url: model.cover(track), aspect: 1, symbol: "music.note").frame(width: songThumb)
                VStack(alignment: .leading, spacing: 2) {
                    Text(track.title)
                        .fontWeight(playing ? .bold : .regular)
                        .foregroundStyle(playing ? AnyShapeStyle(.tint) : AnyShapeStyle(Color.primary))
                    Text([track.artist, track.album].compactMap { $0 }.joined(separator: " · "))
                        .font(.caption).foregroundStyle(Color.secondary)
                }
                .lineLimit(1)
                Spacer()
                Text(track.durationText).foregroundStyle(Color.secondary).monospacedDigit()
            }
            .padding(.vertical, 6)
            .contentShape(Rectangle())
        }
        .rowButtonStyle()
        .trackActions(track)
    }
}

#if os(tvOS)
private let songThumb: CGFloat = 80
#else
private let songThumb: CGFloat = 44
#endif

/// "Hi-Res 24-bit/96 kHz", "Lossless 16-bit/44.1 kHz", or the codec for lossy audio.
struct QualityBadge: View {
    let quality: Quality

    var body: some View {
        if let tier = quality.tier {
            HStack(spacing: 6) {
                Image(systemName: tier == "Hi-Res" ? "waveform.badge.plus" : "waveform")
                Text(tier).fontWeight(.semibold)
                Text(quality.detail).foregroundStyle(.secondary)
            }
            .font(.caption)
            .padding(.horizontal, 10)
            .padding(.vertical, 4)
            .overlay(Capsule().strokeBorder(.secondary.opacity(0.5)))
            .accessibilityElement(children: .combine)
        } else {
            Text(quality.detail).font(.caption).foregroundStyle(.secondary)
        }
    }
}

struct ArtistView: View {
    let artist: Artist

    var body: some View {
        ScrollView {
            HStack {
                PlayShuffleButtons(tracks: artist.tracks)
                FavoriteButton(favorite: artist.favorite).buttonStyle(.bordered).controlSize(.large)
            }
            .padding(.horizontal)
            // Oldest first, each with its year.
            AlbumGrid(albums: artist.albums, showArtist: false)
        }
        .navigationTitle(artist.name)
    }
}

struct AlbumView: View {
    @Environment(AppModel.self) private var model
    let album: Album

    var body: some View {
        // Not a List: a row holding the artist link would take focus as one cell on TV, hiding Play.
        ScrollView {
            VStack(alignment: .leading, spacing: 0) {
                header.padding(.bottom, 24)
                let multiDisc = album.discs.count > 1
                ForEach(album.discs, id: \.self) { disc in
                    if multiDisc {
                        Text("Disc \(disc)").font(.headline).foregroundStyle(.secondary)
                            .padding(.top, 16).padding(.bottom, 4)
                    }
                    ForEach(album.tracks.filter { ($0.disc ?? 1) == disc }) { row($0) }
                }
                #if os(iOS)
                VStack(alignment: .leading, spacing: 2) { details }
                    .font(.footnote).foregroundStyle(.secondary)
                    .padding(.top, 20)
                #endif
            }
            .padding()
        }
        #if os(iOS)
        .navigationTitle(album.title)
        .navigationBarTitleDisplayMode(.inline)
        #endif
    }

    private func row(_ track: Item) -> some View {
        let playing = model.audio.current?.id == track.id
        let i = album.tracks.firstIndex(of: track) ?? 0
        return Button {
            if let api = model.api { model.audio.play(album.tracks, from: i, api: api) }
        } label: {
            HStack(spacing: 12) {
                Group {
                    if playing { Image(systemName: "speaker.wave.2.fill").foregroundStyle(.tint) }
                    else { Text(track.track.map(String.init) ?? "").foregroundStyle(Color.secondary) }
                }
                .frame(width: trackNumberWidth, alignment: .trailing)
                VStack(alignment: .leading, spacing: 2) {
                    Text(track.title)
                        .fontWeight(playing ? .bold : .regular)
                        // Explicit colors: tvOS buttons tint hierarchical styles.
                        .foregroundStyle(playing ? AnyShapeStyle(.tint) : AnyShapeStyle(Color.primary))
                    if let artist = track.artist, artist != album.artist {
                        Text(artist).font(.caption).foregroundStyle(Color.secondary)
                    }
                }
                .lineLimit(1)
                Spacer()
                FavoriteMark(favorite: track.favorite)
                Text(track.durationText).foregroundStyle(Color.secondary).monospacedDigit()
            }
            .padding(.vertical, 10)
            .contentShape(Rectangle())
            #if os(iOS)
            .overlay(alignment: .bottom) {
                Rectangle().fill(.separator).frame(height: 0.5).padding(.leading, trackNumberWidth + 12)
            }
            #endif
        }
        .rowButtonStyle()
        .trackActions(track)
    }

    /// Release date, length and label.
    @ViewBuilder private var details: some View {
        if let date = album.releaseDate { Text(Item.releaseText(date)) }
        Text("\(album.tracks.count == 1 ? "1 song" : "\(album.tracks.count) songs"), \(Item.length(album.duration))")
        if let label = album.label { Text(label) }
    }

    private var artistLink: some View {
        NavigationLink(value: model.music?.artist(named: album.artist)) {
            Text(album.artist).foregroundStyle(.tint)
        }
        .disabled(model.music == nil)
    }

    /// Genre and year, the line under the artist.
    private var kind: Text? {
        let parts = [album.genre?.uppercased(), album.year.map(String.init)].compactMap { $0 }
        return parts.isEmpty ? nil : Text(parts.joined(separator: " · "))
    }

    private var header: some View {
        #if os(tvOS)
        HStack(alignment: .top, spacing: 60) {
            Artwork(url: model.image(album.cover), aspect: 1, symbol: "music.note").frame(width: 520)
            VStack(alignment: .leading, spacing: 14) {
                Text(album.title).font(.title2.bold())
                artistLink
                kind?.font(.callout).foregroundStyle(.secondary)
                VStack(alignment: .leading, spacing: 4) { details }.font(.callout).foregroundStyle(.secondary)
                if let quality = album.quality { QualityBadge(quality: quality) }
                HStack {
                    PlayShuffleButtons(tracks: album.tracks)
                    FavoriteButton(favorite: album.favorite).buttonStyle(.bordered).controlSize(.large)
                }
                .frame(maxWidth: 760).padding(.top, 20)
            }
            Spacer(minLength: 0)
        }
        #else
        VStack(spacing: 8) {
            Artwork(url: model.image(album.cover), aspect: 1, symbol: "music.note")
                .frame(maxWidth: 260)
                .shadow(color: .black.opacity(0.2), radius: 12, y: 6)
                .padding(.bottom, 8)
            Text(album.title).font(.title2.bold()).multilineTextAlignment(.center)
            artistLink.font(.title3)
            kind?.font(.caption.weight(.semibold)).foregroundStyle(.secondary)
            if let quality = album.quality { QualityBadge(quality: quality) }
            HStack {
                PlayShuffleButtons(tracks: album.tracks)
                FavoriteButton(favorite: album.favorite).buttonStyle(.bordered).controlSize(.large)
            }
            .padding(.top, 8)
        }
        .frame(maxWidth: .infinity)
        #endif
    }
}

#if os(tvOS)
private let trackNumberWidth: CGFloat = 50
#else
private let trackNumberWidth: CGFloat = 24
#endif

/// The current track with play/pause and skip: above the iPhone's tab bar, atop Listen on TV.
/// Opens Now Playing: a sheet on iPhone, full screen on TV.
struct NowPlayingCard: View {
    @Environment(AppModel.self) private var model
    @State private var expanded = false

    var body: some View {
        let audio = model.audio
        if let track = audio.current {
            HStack(spacing: 16) {
                Button { expanded = true } label: {
                    HStack(spacing: 16) {
                        Artwork(url: model.cover(track), aspect: 1, symbol: "music.note").frame(width: nowPlayingThumb)
                        VStack(alignment: .leading) {
                            Text(track.title).font(.headline).lineLimit(1)
                            Text(track.artist ?? "").font(.caption).foregroundStyle(.secondary).lineLimit(1)
                        }
                        Spacer()
                    }
                    .contentShape(Rectangle())
                }
                .accessibilityLabel("Now Playing: \(track.title)")
                Button { audio.toggle() } label: { Image(systemName: audio.isPlaying ? "pause.fill" : "play.fill").font(.title3) }
                    .accessibilityLabel(audio.isPlaying ? "Pause" : "Play")
                Button { audio.next() } label: { Image(systemName: "forward.fill").font(.title3) }
                    .accessibilityLabel("Next")
            }
            #if os(tvOS)
            .fullScreenCover(isPresented: $expanded) { TVNowPlayingView() }
            #else
            .buttonStyle(.plain)
            .padding(10)
            .background(.regularMaterial, in: RoundedRectangle(cornerRadius: 16))
            .sheet(isPresented: $expanded) { NowPlayingView() }
            #endif
        }
    }
}

#if os(tvOS)
private let nowPlayingThumb: CGFloat = 80

/// Full screen on TV: big cover, what is playing, progress and the controls.
/// Play/Pause on the remote works anywhere on it; Menu goes back.
struct TVNowPlayingView: View {
    @Environment(AppModel.self) private var model
    @FocusState private var playFocused: Bool

    var body: some View {
        let audio = model.audio
        ZStack {
            Color.black.ignoresSafeArea()
            if let track = audio.current {
                AsyncImage(url: model.cover(track)) { $0.resizable().scaledToFill() } placeholder: { Color.black }
                    .blur(radius: 80, opaque: true)
                    .overlay(Color.black.opacity(0.55))
                    .ignoresSafeArea()
                HStack(alignment: .center, spacing: 90) {
                    Artwork(url: model.cover(track), aspect: 1, symbol: "music.note")
                        .frame(width: 680)
                        .shadow(color: .black.opacity(0.5), radius: 40, y: 20)
                    VStack(alignment: .leading, spacing: 18) {
                        Text(track.title).font(.title.bold()).lineLimit(2)
                        if let artist = track.artist { Text(artist).font(.title3) }
                        Text([track.album, track.year.map(String.init)].compactMap { $0 }.joined(separator: " · "))
                            .font(.headline).foregroundStyle(.secondary)
                        if let quality = track.quality { QualityBadge(quality: quality) }
                        VStack(spacing: 8) {
                            ProgressView(value: min(audio.elapsed, track.duration), total: max(track.duration, 1))
                                .tint(.white)
                            HStack {
                                Text(Item.clock(audio.elapsed))
                                Spacer()
                                Text("-" + Item.clock(max(track.duration - audio.elapsed, 0)))
                            }
                            .font(.caption.monospacedDigit()).foregroundStyle(.secondary)
                        }
                        .padding(.top, 20)
                        HStack(spacing: 30) {
                            Button { audio.previous() } label: { Image(systemName: "backward.fill") }
                                .accessibilityLabel("Previous")
                            Button { audio.toggle() } label: { Image(systemName: audio.isPlaying ? "pause.fill" : "play.fill") }
                                .accessibilityLabel(audio.isPlaying ? "Pause" : "Play")
                                .focused($playFocused)
                            Button { audio.next() } label: { Image(systemName: "forward.fill") }
                                .accessibilityLabel("Next")
                            Button { audio.toggleShuffle() } label: {
                                Image(systemName: "shuffle").foregroundStyle(audio.shuffled ? AnyShapeStyle(.tint) : AnyShapeStyle(.primary))
                            }
                            .accessibilityLabel("Shuffle")
                            FavoriteButton(favorite: track.favorite, item: track)
                        }
                        .font(.title2)
                        if let next = audio.upNext.first {
                            Text("Up next: \(next.title)" + (next.artist.map { " · \($0)" } ?? ""))
                                .font(.callout).foregroundStyle(.secondary).lineLimit(1)
                                .padding(.top, 10)
                        }
                    }
                    .frame(maxWidth: 820, alignment: .leading)
                }
                .padding(80)
            } else {
                Text("Nothing playing").foregroundStyle(.secondary)
            }
        }
        .onPlayPauseCommand { audio.toggle() }
        .onAppear { playFocused = true }
    }
}
#else
private let nowPlayingThumb: CGFloat = 48

/// Big artwork, a scrubber, controls and what plays next.
struct NowPlayingView: View {
    @Environment(AppModel.self) private var model
    @State private var scrubbing: Double?

    var body: some View {
        let audio = model.audio
        NavigationStack {
            List {
                if let track = audio.current {
                    Section {
                        VStack(spacing: 16) {
                            Artwork(url: model.cover(track), aspect: 1, symbol: "music.note")
                                .frame(maxWidth: 320)
                                .shadow(radius: 12, y: 6)
                            VStack(spacing: 4) {
                                Text(track.title).font(.title3.bold()).multilineTextAlignment(.center)
                                Text(track.artist ?? "").foregroundStyle(.tint).multilineTextAlignment(.center)
                                Text([track.album, track.year.map(String.init)].compactMap { $0 }.joined(separator: " · "))
                                    .foregroundStyle(.secondary).multilineTextAlignment(.center)
                                if let quality = track.quality { QualityBadge(quality: quality).padding(.top, 4) }
                            }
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
                            HStack(spacing: 44) {
                                Button { audio.toggleShuffle() } label: {
                                    Image(systemName: "shuffle").foregroundStyle(audio.shuffled ? AnyShapeStyle(.tint) : AnyShapeStyle(.secondary))
                                }
                                Button { audio.previous() } label: { Image(systemName: "backward.fill") }
                                Button { audio.toggle() } label: { Image(systemName: audio.isPlaying ? "pause.circle.fill" : "play.circle.fill").font(.system(size: 56)).foregroundStyle(.tint) }
                                Button { audio.next() } label: { Image(systemName: "forward.fill") }
                                FavoriteButton(favorite: track.favorite, item: track)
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
                                        Artwork(url: model.cover(next), aspect: 1, symbol: "music.note").frame(width: 40)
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
                                .trackActions(next, swipe: true)
                            }
                        }
                    }
                } else {
                    Text("Nothing playing").foregroundStyle(.secondary)
                }
            }
            .navigationTitle("Now Playing")
            .navigationBarTitleDisplayMode(.inline)
        }
        .presentationDragIndicator(.visible)
    }
}
#endif
