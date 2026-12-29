#if os(iOS)
import AVKit
#endif
import SwiftUI

/// Music: what's playing, artists as a row of portraits, then every album as a grid of covers.
struct MusicView: View {
    @Environment(AppModel.self) private var model
    @State private var visits = 0

    var body: some View {
        let _ = visits
        NavigationStack {
            ScrollView {
                VStack(alignment: .leading, spacing: DS.shelfGap * 0.8) {
                    TVPageTitle(title: "Music")
                    #if os(tvOS)
                    if model.audio.current != nil { NowPlayingBanner().pageMargins() }
                    #endif
                    if let music = model.music {
                        if music.albums.isEmpty {
                            EmptyState(title: "No music yet", message: "Add a folder of music on the server.", symbol: "music.note")
                        } else {
                            favorites(music)
                            Shelf(title: "Artists") {
                                ForEach(music.artists) { artist in
                                    NavigationLink(value: artist) {
                                        CircleCard(url: model.image(artist.albums[0].cover), title: artist.name,
                                                   subtitle: artist.albums.count == 1 ? "1 album" : "\(artist.albums.count) albums")
                                    }
                                    .lockupButton()
                                }
                            }
                            VStack(alignment: .leading, spacing: DS.headerGap) {
                                SectionHeader(title: "Albums", subtitle: "\(music.albums.count) albums").pageMargins()
                                AlbumGrid(albums: music.albums)
                            }
                        }
                    } else {
                        LoadingShelves(rows: 2)
                    }
                }
                .padding(.vertical, DS.headerGap)
            }
            .canvas()
            .miniPlayerClearance()
            .pageTitle("Music")
            .profileToolbarButton()
            .musicDestinations()
            .onAppear { visits += 1 }
            .task(id: model.progressVersion) { await model.loadMusic() }
            #if !os(tvOS)
            .refreshable {
                await model.loadMusic(force: true)
                await model.loadFavorites()
            }
            #endif
        }
    }

    /// Favorite albums and artists, then songs, newest first.
    @ViewBuilder private func favorites(_ music: MusicCatalog) -> some View {
        let favorites = model.favorites
        let newest = { (a: Favorite, b: Favorite) in (favorites.rank(a) ?? .max) < (favorites.rank(b) ?? .max) }
        let albums = music.albums.filter { favorites.contains($0.favorite) }.sorted { newest($0.favorite, $1.favorite) }
        let artists = music.artists.filter { favorites.contains($0.favorite) }.sorted { newest($0.favorite, $1.favorite) }
        let songs = favorites.items("track")
        if !albums.isEmpty || !artists.isEmpty || !songs.isEmpty {
            Shelf(title: "Favorites") {
                ForEach(albums) { AlbumCard(album: $0).frame(width: DS.square) }
                ForEach(artists) { artist in
                    NavigationLink(value: artist) {
                        CircleCard(url: model.image(artist.albums[0].cover), title: artist.name, subtitle: "Artist")
                    }
                    .lockupButton()
                }
                ForEach(Array(songs.enumerated()), id: \.element.id) { i, song in
                    let current = model.audio.current?.id == song.id
                    Button {
                        if let api = model.api { model.audio.playOrToggle(songs, from: i, api: api) }
                    } label: {
                        SquareCard(url: model.cover(song), title: song.title, subtitle: song.artist,
                                   playing: current ? model.audio.isPlaying : nil)
                    }
                    .lockupButton()
                    .trackActions(song)
                }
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
        CardGrid(items: albums, width: DS.square) { album in
            AlbumCard(album: album, showArtist: showArtist)
        }
    }
}

struct AlbumCard: View {
    @Environment(AppModel.self) private var model
    let album: Album
    var showArtist = true

    var body: some View {
        NavigationLink(value: album) {
            SquareCard(url: model.image(album.cover), title: album.title,
                       subtitle: showArtist ? album.artist : album.year.map(String.init), width: nil)
        }
        .lockupButton()
    }
}

/// Play and Shuffle, side by side: sized to their labels on TV, sharing the width on iPhone.
struct PlayShuffleButtons: View {
    #if os(tvOS)
    private let fill: CGFloat? = nil
    #else
    private let fill: CGFloat? = .infinity
    #endif
    @Environment(AppModel.self) private var model
    let tracks: [Item]

    var body: some View {
        HStack(spacing: DS.gutter / 2) {
            Button {
                if let api = model.api { model.audio.play(tracks, from: 0, api: api) }
            } label: { Label("Play", systemImage: "play.fill").frame(maxWidth: fill) }
                .dsButton(.primary)
            Button {
                if let api = model.api { model.audio.shuffle(tracks, api: api) }
            } label: { Label("Shuffle", systemImage: "shuffle").frame(maxWidth: fill) }
                .dsButton(.secondary)
        }
    }
}

/// "Hi-Res 24-bit/96 kHz", "Lossless 16-bit/44.1 kHz", or the codec for lossy audio.
struct QualityBadge: View {
    let quality: Quality

    var body: some View {
        if let tier = quality.tier {
            HStack(spacing: 6) {
                Image(systemName: tier == "Hi-Res" ? "waveform.badge.plus" : "waveform")
                Text(tier).fontWeight(.bold)
                Text(quality.detail).foregroundStyle(DS.Color.secondary)
            }
            .font(.system(.caption2, weight: .semibold))
            .foregroundStyle(DS.Color.primary)
            .padding(.horizontal, 10)
            .padding(.vertical, 4)
            .overlay(Capsule().strokeBorder(DS.Color.secondary, lineWidth: 1.5))
            .accessibilityElement(children: .combine)
        } else {
            Badge(quality.detail)
        }
    }
}

struct ArtistView: View {
    @Environment(AppModel.self) private var model
    let artist: Artist

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: DS.shelfGap * 0.6) {
                HStack(alignment: .center, spacing: DS.gutter) {
                    ArtView(url: model.image(artist.albums[0].cover), aspect: 1, title: artist.name, symbol: "music.mic")
                        .frame(width: DS.circle * 1.2)
                        .clipShape(Circle())
                    VStack(alignment: .leading, spacing: DS.headerGap) {
                        Text(artist.name).font(DS.Font.display).foregroundStyle(.white)
                        Text(artist.albums.count == 1 ? "1 album" : "\(artist.albums.count) albums")
                            .font(DS.Font.meta).foregroundStyle(DS.Color.secondary)
                        HStack(spacing: DS.gutter / 2) {
                            PlayShuffleButtons(tracks: artist.tracks).frame(maxWidth: buttonsWidth)
                            FavoriteButton(favorite: artist.favorite).dsButton(.icon)
                            #if os(tvOS)
                            if model.audio.current != nil {
                                TVNowPlayingButton()
                            }
                            #endif
                        }
                    }
                }
                .pageMargins()
                // Oldest first, each with its year.
                AlbumGrid(albums: artist.albums, showArtist: false)
            }
            .padding(.vertical, DS.headerGap)
        }
        .miniPlayerClearance()
        .hidesTabBarOnTV()
        .background { AlbumBackdrop(url: model.image(artist.albums[0].cover), title: artist.name) }
        #if os(iOS)
        .navigationTitle(artist.name)
        .navigationBarTitleDisplayMode(.inline)
        #endif
    }

    #if os(tvOS)
    private let buttonsWidth: CGFloat = 560
    #else
    private let buttonsWidth: CGFloat = 280
    #endif
}

/// A cover blurred to fill the screen, dark enough for white text: the album's color, not its picture.
struct AlbumBackdrop: View {
    let url: URL
    let title: String

    var body: some View {
        RemoteImage(url: url) { image, _ in
            ZStack {
                DS.Color.canvas.overlay {
                    if let image {
                        Image(uiImage: image).resizable().scaledToFill()
                            .blur(radius: 90, opaque: true)
                            .saturation(1.4)
                            .opacity(0.75)
                    }
                }
                .clipped()
                LinearGradient(colors: [.black.opacity(0.35), DS.Color.canvas.opacity(0.9)], startPoint: .top, endPoint: .bottom)
            }
        }
        .ignoresSafeArea()
    }
}

struct AlbumView: View {
    @Environment(AppModel.self) private var model
    let album: Album

    var body: some View {
        // Not a List: a row holding the artist link would take focus as one cell on TV, hiding Play.
        #if os(tvOS)
        HStack(alignment: .top, spacing: 80) {
            VStack(alignment: .leading, spacing: 18) {
                cover.frame(width: 460)
                titleBlock
                HStack(spacing: DS.gutter / 2) {
                    PlayShuffleButtons(tracks: album.tracks)
                    FavoriteButton(favorite: album.favorite).dsButton(.icon)
                }
                .padding(.top, 8)
                if model.audio.current != nil {
                    TVNowPlayingButton()
                        .padding(.top, 4)
                }
                Spacer(minLength: 0)
            }
            .frame(width: 560, alignment: .leading)
            .padding(.top, 40)
            .tvFocusSection()
            ScrollView {
                VStack(alignment: .leading, spacing: 0) {
                    tracks
                    VStack(alignment: .leading, spacing: 4) { details }
                        .font(DS.Font.cardSubtitle).foregroundStyle(DS.Color.tertiary)
                        .padding(.top, 30).padding(.leading, 24)
                }
                .padding(.vertical, 40)
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            .tvFocusSection()
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .leading)
        .pageMargins()
        .hidesTabBarOnTV()
        .background { AlbumBackdrop(url: model.image(album.cover), title: album.title) }
        #else
        ScrollView {
            VStack(alignment: .leading, spacing: 0) {
                VStack(spacing: 10) {
                    cover.frame(maxWidth: 260).padding(.bottom, 6)
                    titleBlock.multilineTextAlignment(.center)
                    HStack(spacing: DS.gutter / 2) {
                        PlayShuffleButtons(tracks: album.tracks)
                        FavoriteButton(favorite: album.favorite).dsButton(.icon)
                    }
                    .padding(.top, 6)
                }
                .frame(maxWidth: .infinity)
                .padding(.bottom, 20)
                tracks
                VStack(alignment: .leading, spacing: 2) { details }
                    .font(.footnote).foregroundStyle(DS.Color.secondary)
                    .padding(.top, 20)
            }
            .padding()
        }
        .miniPlayerClearance()
        .background { AlbumBackdrop(url: model.image(album.cover), title: album.title) }
        .navigationTitle(album.title)
        .navigationBarTitleDisplayMode(.inline)
        #endif
    }

    private var cover: some View {
        ArtView(url: model.image(album.cover), aspect: 1, title: album.title, subtitle: album.artist, symbol: "music.note")
            .shadow(color: .black.opacity(0.45), radius: 30, y: 16)
    }

    @ViewBuilder private var titleBlock: some View {
        #if os(tvOS)
        let align = HorizontalAlignment.leading
        #else
        let align = HorizontalAlignment.center
        #endif
        VStack(alignment: align, spacing: 6) {
            Text(album.title).font(DS.Font.pageTitle).foregroundStyle(.white).lineLimit(2)
            artistLink
            HStack(spacing: 12) {
                kind?.font(DS.Font.eyebrow).foregroundStyle(DS.Color.secondary)
                if let quality = album.quality { QualityBadge(quality: quality) }
            }
        }
    }

    @ViewBuilder private var tracks: some View {
        let multiDisc = album.discs.count > 1
        ForEach(album.discs, id: \.self) { disc in
            if multiDisc {
                Text("Disc \(disc)").font(DS.Font.eyebrow).foregroundStyle(DS.Color.tertiary)
                    .padding(.top, 20).padding(.bottom, 6).padding(.leading, trackInset)
            }
            ForEach(album.tracks.filter { ($0.disc ?? 1) == disc }) { row($0) }
        }
    }

    private func row(_ track: Item) -> some View {
        let current = model.audio.current?.id == track.id
        let i = album.tracks.firstIndex(of: track) ?? 0
        return Button {
            if let api = model.api { model.audio.playOrToggle(album.tracks, from: i, api: api) }
        } label: {
            HStack(spacing: 16) {
                Group {
                    if current { TrackPlayingIndicator(isPlaying: model.audio.isPlaying) }
                    else { Text(track.track.map(String.init) ?? "").opacity(0.5) }
                }
                .frame(width: trackNumberWidth, alignment: .trailing)
                .monospacedDigit()
                VStack(alignment: .leading, spacing: 2) {
                    Text(track.title)
                        .fontWeight(current ? .bold : .regular)
                        .foregroundStyle(current ? AnyShapeStyle(DS.Color.accent) : AnyShapeStyle(.primary))
                    if let artist = track.artist, artist != album.artist {
                        Text(artist).font(DS.Font.cardSubtitle).opacity(0.6)
                    }
                }
                .lineLimit(1)
                Spacer()
                FavoriteMark(favorite: track.favorite)
                Text(track.durationText).opacity(0.5).monospacedDigit()
            }
            .contentShape(Rectangle())
            #if os(iOS)
            .overlay(alignment: .bottom) {
                Rectangle().fill(DS.Color.hairline).frame(height: 0.5).padding(.leading, trackNumberWidth + 16).offset(y: 10)
            }
            #endif
        }
        .buttonStyle(RowButtonStyle())
        .accessibilityValue(current ? (model.audio.isPlaying ? "Playing" : "Paused") : "")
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
            Text(album.artist).font(DS.Font.meta)
        }
        #if os(tvOS)
        .buttonStyle(PillButtonStyle(selected: false))
        .padding(.leading, -26)
        #else
        .foregroundStyle(DS.Color.accent)
        #endif
        .disabled(model.music == nil)
    }

    /// Genre and year, the line under the artist.
    private var kind: Text? {
        let parts = [album.genre?.uppercased(), album.year.map(String.init)].compactMap { $0 }
        return parts.isEmpty ? nil : Text(parts.joined(separator: " · "))
    }

    #if os(tvOS)
    private let trackNumberWidth: CGFloat = 44
    private let trackInset: CGFloat = 24
    #else
    private let trackNumberWidth: CGFloat = 24
    private let trackInset: CGFloat = 12
    #endif
}

/// The current track above the iPhone's tab bar. Opens Now Playing as a sheet.
struct NowPlayingCard: View {
    @Environment(AppModel.self) private var model
    @State private var expanded = false

    var body: some View {
        let audio = model.audio
        if let track = audio.current {
            HStack(spacing: 12) {
                Button { expanded = true } label: {
                    HStack(spacing: 12) {
                        ArtView(url: model.cover(track), aspect: 1, title: track.album ?? track.title, symbol: "music.note")
                            .frame(width: 44)
                        VStack(alignment: .leading, spacing: 1) {
                            Text(track.title).font(.subheadline.weight(.semibold)).lineLimit(1)
                            Text(track.artist ?? "").font(.caption).foregroundStyle(DS.Color.secondary).lineLimit(1)
                        }
                        Spacer(minLength: 4)
                    }
                    .contentShape(Rectangle())
                }
                .accessibilityLabel("Now Playing: \(track.title)")
                #if os(iOS)
                AirPlayButton(tint: UIColor(DS.Color.secondary))
                    .frame(width: 28, height: 28)
                #endif
                Button { audio.toggle() } label: { Image(systemName: audio.isPlaying ? "pause.fill" : "play.fill").font(.title3) }
                    .accessibilityLabel(audio.isPlaying ? "Pause" : "Play")
                Button { audio.next() } label: { Image(systemName: "forward.fill").font(.title3) }
                    .accessibilityLabel("Next")
                if !audio.isPlaying {
                    Button { audio.stop() } label: {
                        Image(systemName: "xmark")
                            .font(.callout.weight(.semibold))
                            .foregroundStyle(DS.Color.secondary)
                            .frame(width: 28, height: 28)
                            .contentShape(Rectangle())
                    }
                    .accessibilityLabel("Dismiss")
                    .accessibilityIdentifier("mini-player-dismiss")
                }
            }
            .buttonStyle(.plain)
            .foregroundStyle(.white)
            .padding(.horizontal, 10)
            .padding(.vertical, 8)
            .background(.ultraThickMaterial, in: RoundedRectangle(cornerRadius: 16, style: .continuous))
            .environment(\.colorScheme, .dark)
            .shadow(color: .black.opacity(0.3), radius: 16, y: 6)
            #if os(iOS)
            .sheet(isPresented: $expanded) { NowPlayingView() }
            #endif
        }
    }
}

#if os(tvOS)
/// Compact quick-access button on Album/Artist pages to jump straight to Now Playing.
struct TVNowPlayingButton: View {
    @Environment(AppModel.self) private var model
    @State private var expanded = false

    var body: some View {
        if let track = model.audio.current {
            Button { expanded = true } label: {
                HStack(spacing: 14) {
                    TrackPlayingIndicator(isPlaying: model.audio.isPlaying)
                    Text(track.title).lineLimit(1)
                }
            }
            .dsButton(.secondary)
            .accessibilityLabel("Now Playing: \(track.title)")
            .fullScreenCover(isPresented: $expanded) { TVNowPlayingView() }
        }
    }
}

/// Atop Music on TV: the current track over its blurred cover. Opens Now Playing full screen.
struct NowPlayingBanner: View {
    @Environment(AppModel.self) private var model
    @State private var expanded = false

    var body: some View {
        if let track = model.audio.current {
            Button { expanded = true } label: {
                HStack(spacing: 30) {
                    ArtView(url: model.cover(track), aspect: 1, title: track.album ?? track.title, symbol: "music.note")
                        .frame(width: 150)
                        .shadow(color: .black.opacity(0.4), radius: 12, y: 6)
                    VStack(alignment: .leading, spacing: 6) {
                        Text("NOW PLAYING").font(DS.Font.eyebrow).kerning(1).foregroundStyle(DS.Color.accent)
                        Text(track.title).font(.system(.title3, weight: .bold)).lineLimit(1)
                        Text([track.artist, track.album].compactMap { $0 }.joined(separator: " · "))
                            .font(DS.Font.cardSubtitle).foregroundStyle(DS.Color.secondary).lineLimit(1)
                        ProgressBar(value: min(model.audio.elapsed / max(track.duration, 1), 1)).frame(width: 420).padding(.top, 8)
                    }
                    Spacer()
                    Image(systemName: model.audio.isPlaying ? "waveform" : "pause.fill")
                        .font(.system(size: 44, weight: .semibold))
                        .foregroundStyle(DS.Color.secondary)
                        .symbolEffect(.variableColor.iterative, isActive: model.audio.isPlaying)
                        .padding(.trailing, 20)
                }
                .padding(24)
                .frame(maxWidth: .infinity)
                .background {
                    AlbumBackdrop(url: model.cover(track), title: track.title)
                        .clipShape(RoundedRectangle(cornerRadius: 20, style: .continuous))
                }
                .lockupArt()
            }
            .lockupButton()
            .accessibilityLabel("Now Playing: \(track.title)")
            .fullScreenCover(isPresented: $expanded) { TVNowPlayingView() }
        }
    }
}

/// Full screen on TV: big cover over its own blurred color, what is playing, progress and the controls.
/// Play/Pause on the remote works anywhere on it; Menu goes back.
struct TVNowPlayingView: View {
    @Environment(AppModel.self) private var model
    @FocusState private var playFocused: Bool

    var body: some View {
        let audio = model.audio
        ZStack {
            Color.black.ignoresSafeArea()
            if let track = audio.current {
                AlbumBackdrop(url: model.cover(track), title: track.title)
                HStack(alignment: .center, spacing: 100) {
                    ArtView(url: model.cover(track), aspect: 1, title: track.album ?? track.title, symbol: "music.note")
                        .frame(width: 720)
                        .shadow(color: .black.opacity(0.5), radius: 50, y: 24)
                    VStack(alignment: .leading, spacing: 14) {
                        Text(track.title).font(DS.Font.display).foregroundStyle(.white).lineLimit(2)
                        if let artist = track.artist { Text(artist).font(.system(.title3, weight: .medium)).foregroundStyle(.white.opacity(0.85)) }
                        HStack(spacing: 14) {
                            Text([track.album, track.year.map(String.init)].compactMap { $0 }.joined(separator: " · "))
                                .font(DS.Font.meta).foregroundStyle(DS.Color.secondary)
                            if let quality = track.quality { QualityBadge(quality: quality) }
                        }
                        VStack(spacing: 10) {
                            ProgressBar(value: min(audio.elapsed / max(track.duration, 1), 1), height: 8)
                            HStack {
                                Text(Item.clock(audio.elapsed))
                                Spacer()
                                Text("-" + Item.clock(max(track.duration - audio.elapsed, 0)))
                            }
                            .font(DS.Font.cardSubtitle.monospacedDigit()).foregroundStyle(DS.Color.secondary)
                        }
                        .padding(.top, 30)
                        HStack(spacing: 28) {
                            Button { audio.previous() } label: { Image(systemName: "backward.fill") }
                                .dsButton(.icon)
                                .accessibilityLabel("Previous")
                            Button { audio.toggle() } label: { Image(systemName: audio.isPlaying ? "pause.fill" : "play.fill").frame(width: 50, height: 50) }
                                .dsButton(.icon)
                                .accessibilityLabel(audio.isPlaying ? "Pause" : "Play")
                                .focused($playFocused)
                            Button { audio.next() } label: { Image(systemName: "forward.fill") }
                                .dsButton(.icon)
                                .accessibilityLabel("Next")
                            Button { audio.toggleShuffle() } label: {
                                Image(systemName: "shuffle").foregroundStyle(audio.shuffled ? AnyShapeStyle(DS.Color.accent) : AnyShapeStyle(.primary))
                            }
                            .dsButton(.icon)
                            .accessibilityLabel("Shuffle")
                            Button { audio.cycleRepeatMode() } label: {
                                Image(systemName: audio.repeatMode.symbol)
                                    .foregroundStyle(audio.repeatMode != .off ? AnyShapeStyle(DS.Color.accent) : AnyShapeStyle(.primary))
                            }
                            .dsButton(.icon)
                            .accessibilityLabel(audio.repeatMode.label)
                            FavoriteButton(favorite: track.favorite, item: track).dsButton(.icon)
                        }
                        .font(.title2)
                        .padding(.top, 10)
                        if let next = audio.upNext.first {
                            HStack(spacing: 10) {
                                Text("UP NEXT").font(DS.Font.eyebrow).kerning(1).foregroundStyle(DS.Color.tertiary)
                                Text(next.title + (next.artist.map { " · \($0)" } ?? ""))
                                    .font(DS.Font.cardSubtitle).foregroundStyle(DS.Color.secondary).lineLimit(1)
                            }
                            .padding(.top, 20)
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
/// Big artwork over its blurred color, a scrubber, controls and what plays next.
struct NowPlayingView: View {
    @Environment(AppModel.self) private var model
    @State private var scrubbing: Double?

    var body: some View {
        let audio = model.audio
        NavigationStack {
            List {
                if let track = audio.current {
                    Section {
                        VStack(spacing: 18) {
                            ArtView(url: model.cover(track), aspect: 1, title: track.album ?? track.title, symbol: "music.note")
                                .frame(maxWidth: 320)
                                .shadow(color: .black.opacity(0.4), radius: 20, y: 10)
                            VStack(spacing: 4) {
                                Text(track.title).font(.title3.bold()).multilineTextAlignment(.center)
                                Text(track.artist ?? "").foregroundStyle(.white.opacity(0.85)).multilineTextAlignment(.center)
                                Text([track.album, track.year.map(String.init)].compactMap { $0 }.joined(separator: " · "))
                                    .foregroundStyle(DS.Color.secondary).multilineTextAlignment(.center)
                                if let quality = track.quality { QualityBadge(quality: quality).padding(.top, 4) }
                            }
                            VStack(spacing: 2) {
                                Slider(value: Binding(get: { scrubbing ?? audio.elapsed }, set: { scrubbing = $0 }),
                                       in: 0...max(track.duration, 1)) { editing in
                                    if !editing, let s = scrubbing { audio.seek(to: s); scrubbing = nil }
                                }
                                .tint(.white)
                                HStack {
                                    Text(Item.clock(scrubbing ?? audio.elapsed))
                                    Spacer()
                                    Text("-" + Item.clock(max(track.duration - (scrubbing ?? audio.elapsed), 0)))
                                }
                                .font(.caption.monospacedDigit()).foregroundStyle(DS.Color.secondary)
                            }
                            HStack(spacing: 32) {
                                Button { audio.toggleShuffle() } label: {
                                    Image(systemName: "shuffle").foregroundStyle(audio.shuffled ? AnyShapeStyle(DS.Color.accent) : AnyShapeStyle(DS.Color.secondary))
                                }
                                .accessibilityLabel("Shuffle")
                                Button { audio.previous() } label: { Image(systemName: "backward.fill") }
                                    .accessibilityLabel("Previous")
                                Button { audio.toggle() } label: { Image(systemName: audio.isPlaying ? "pause.circle.fill" : "play.circle.fill").font(.system(size: 64)) }
                                    .accessibilityLabel(audio.isPlaying ? "Pause" : "Play")
                                Button { audio.next() } label: { Image(systemName: "forward.fill") }
                                    .accessibilityLabel("Next")
                                Button { audio.cycleRepeatMode() } label: {
                                    Image(systemName: audio.repeatMode.symbol)
                                        .foregroundStyle(audio.repeatMode != .off ? AnyShapeStyle(DS.Color.accent) : AnyShapeStyle(DS.Color.secondary))
                                }
                                .accessibilityLabel(audio.repeatMode.label)
                            }
                            .font(.title2)
                            .foregroundStyle(.white)
                            .buttonStyle(.plain)
                            HStack(spacing: 24) {
                                FavoriteButton(favorite: track.favorite, item: track)
                                    .font(.title3)
                                    .frame(width: 44, height: 44)
                                    .background(Circle().fill(Color.white.opacity(0.16)))
                                    .buttonStyle(.plain)
                                AirPlayButton()
                                    .frame(width: 44, height: 44)
                                    .background(Circle().fill(Color.white.opacity(0.16)))
                            }
                            .padding(.top, 2)
                        }
                        .frame(maxWidth: .infinity)
                        .listRowBackground(Color.clear)
                    }
                    if !audio.upNext.isEmpty {
                        Section("Up Next") {
                            ForEach(Array(audio.upNext.enumerated()), id: \.offset) { offset, next in
                                Button { audio.jump(to: audio.index + 1 + offset) } label: {
                                    HStack(spacing: 12) {
                                        ArtView(url: model.cover(next), aspect: 1, title: next.album ?? next.title, symbol: "music.note").frame(width: 40)
                                        VStack(alignment: .leading) {
                                            Text(next.title).lineLimit(1)
                                            Text(next.artist ?? "").font(.caption).foregroundStyle(DS.Color.secondary).lineLimit(1)
                                        }
                                        Spacer()
                                        Text(next.durationText).font(.caption).foregroundStyle(DS.Color.secondary)
                                    }
                                    .contentShape(Rectangle())
                                }
                                .buttonStyle(.plain)
                                .listRowBackground(Color.white.opacity(0.06))
                            }
                        }
                    }
                } else {
                    Text("Nothing playing").foregroundStyle(.secondary)
                }
            }
            .scrollContentBackground(.hidden)
            .background { if let track = audio.current { AlbumBackdrop(url: model.cover(track), title: track.title) } }
            .navigationTitle("Now Playing")
            .navigationBarTitleDisplayMode(.inline)
        }
        .presentationDragIndicator(.visible)
    }
}

/// System AirPlay 2 route picker styled to match DS tokens.
struct AirPlayButton: UIViewRepresentable {
    var tint: UIColor = .white

    func makeUIView(context: Context) -> AVRoutePickerView {
        let picker = AVRoutePickerView()
        picker.tintColor = tint
        picker.activeTintColor = UIColor(DS.Color.accent)
        picker.prioritizesVideoDevices = false
        picker.accessibilityLabel = "AirPlay"
        return picker
    }

    func updateUIView(_ picker: AVRoutePickerView, context: Context) {
        picker.tintColor = tint
        picker.activeTintColor = UIColor(DS.Color.accent)
    }
}
#endif
