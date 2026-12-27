import Foundation
import Observation

@Observable
final class AppModel {
    private static let serverKey = "server"
    private static let subtitleKey = "subtitleLanguage"

    var server: URL? {
        didSet {
            UserDefaults.standard.set(server?.absoluteString, forKey: Self.serverKey)
            music = nil
            favorites.reset()
            videos = nil
            token = server.flatMap(Keychain.token(for:))
            viewer = nil
        }
    }

    /// This device's sign-in on `server`; nil shows the viewer picker.
    private(set) var token: String?
    /// Who is signed in, once the server has said.
    var viewer: Viewer?
    /// A video is on screen; its player handles the remote's Play/Pause.
    var watching = false

    var api: API? {
        server.map { base in
            API(base: base, token: token, signedOut: { [weak self] in
                Task { @MainActor in self?.forget() }
            })
        }
    }

    func signedIn(_ s: SignedIn) {
        guard let server else { return }
        Keychain.set(s.token, for: server)
        token = s.token
        viewer = s.viewer
        music = nil
        favorites.reset()
        videos = nil
        libraries = []
        audio.stop()
    }

    /// Back to the viewer picker, ending the sign-in on the server too.
    @MainActor func signOut() {
        let api = api
        Task { await api?.logout() }
        forget()
    }

    /// The server dropped the token (PIN changed, viewer removed): pick again.
    @MainActor func forget() {
        if let server { Keychain.set(nil, for: server) }
        token = nil
        viewer = nil
        music = nil
        favorites.reset()
        videos = nil
        audio.stop()
    }

    /// An item's picture. Views showing it can still be drawn once more after the
    /// server is cleared (Change Server), so this never assumes one.
    func image(_ item: Item) -> URL {
        image(item.id)
    }

    func image(_ id: Int) -> URL {
        api?.image(id) ?? URL(string: "about:blank")!
    }

    /// A frame from the video itself, even when a poster sits beside it: episode rows, backdrops.
    func still(_ item: Item) -> URL {
        api?.image(item.id, still: true) ?? URL(string: "about:blank")!
    }

    /// A track's album cover, which may be another track's picture.
    func cover(_ track: Item) -> URL {
        image(music?.album(of: track)?.cover ?? track.id)
    }

    let audio = AudioPlayer()
    let favorites = Favorites()

    @MainActor func toggleFavorite(_ f: Favorite, item: Item? = nil, cover: Int? = nil) {
        favorites.toggle(f, api: api, item: item, cover: cover)
    }

    @MainActor func loadFavorites() async {
        if let api, token != nil { await favorites.load(api: api) }
    }
    var libraries: [Library] = []

    /// Bumped when playback progress may have changed, so lists reload.
    var progressVersion = 0

    /// Language code of the subtitles last picked; nil means off.
    var subtitleLanguage: String? {
        didSet { UserDefaults.standard.set(subtitleLanguage, forKey: Self.subtitleKey) }
    }

    /// Every track in the music libraries, loaded once.
    private(set) var music: MusicCatalog?

    /// Every film and episode in the video libraries; reloaded when progress changes.
    private(set) var videos: VideoCatalog?

    @MainActor
    func loadVideos() async {
        guard let api else { return }
        var items: [Item] = []
        for lib in libraries where lib.videos > 0 {
            items += (try? await api.items(in: lib)) ?? []
        }
        videos = VideoCatalog(items: items)
    }

    init() {
        server = UserDefaults.standard.string(forKey: Self.serverKey).flatMap(URL.init(string:))
        token = server.flatMap(Keychain.token(for:))
        subtitleLanguage = UserDefaults.standard.string(forKey: Self.subtitleKey)
        audio.album = { [weak self] in self?.music?.album(of: $0) }
    }

    @MainActor
    func loadMusic(force: Bool = false) async {
        guard let api, force || music == nil else { return }
        var tracks: [Item] = []
        for lib in libraries where lib.tracks > 0 {
            tracks += ((try? await api.items(in: lib)) ?? []).filter { $0.kind == "track" }
        }
        if let albums = try? await api.albums() {
            music = MusicCatalog(albums: albums, tracks: tracks)
        } else {
            music = MusicCatalog(tracks: tracks)
        }
    }

    /// Accepts "host", "host:port" or a full URL; the server's default port is 8096.
    static func serverURL(from text: String) -> URL? {
        var t = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !t.isEmpty else { return nil }
        if !t.contains("://") { t = "http://" + t }
        guard var parts = URLComponents(string: t), parts.host?.isEmpty == false else { return nil }
        if parts.port == nil && parts.scheme == "http" { parts.port = 8096 }
        parts.path = ""
        return parts.url
    }
}

struct Album: Hashable, Identifiable {
    let title: String
    /// Who the album is by: the album artist, "Various Artists" for compilations.
    let artist: String
    /// In disc and track order.
    let tracks: [Item]
    /// The item whose picture is the cover.
    var cover: Int
    /// The folder it's in and its album-artist tag as the server has them, to name it as a favorite.
    var library: String?
    var albumArtist: String?
    var year: Int?
    var releaseDate: String?
    var genre: String?
    var label: String?
    var quality: Quality?
    var id: String { artist + "\u{1}" + title }

    var duration: Double { tracks.reduce(0) { $0 + $1.duration } }
    var discs: [Int] { Array(Set(tracks.map { $0.disc ?? 1 })).sorted() }
}

struct Artist: Hashable, Identifiable {
    let name: String
    /// Oldest first; undated albums last.
    let albums: [Album]
    var id: String { name }
    var tracks: [Item] { albums.flatMap(\.tracks) }
}

private func byDiscAndTrack(_ a: Item, _ b: Item) -> Bool {
    (a.disc ?? 1, a.track ?? 0, a.title) < (b.disc ?? 1, b.track ?? 0, b.title)
}

struct MusicCatalog {
    let albums: [Album]
    let artists: [Artist]
    private let albumOfTrack: [Int: Album]

    /// Albums as the server grouped them, filled in with the viewer's tracks.
    init(albums info: [AlbumInfo], tracks: [Item]) {
        let byID = Dictionary(tracks.map { ($0.id, $0) }, uniquingKeysWith: { a, _ in a })
        self.init(albums: info.compactMap { a in
            let tracks = a.trackIds.compactMap { byID[$0] }.sorted(by: byDiscAndTrack)
            guard !tracks.isEmpty else { return nil }
            return Album(title: a.album, artist: a.albumArtist ?? tracks[0].artist ?? "Unknown Artist", tracks: tracks,
                         cover: a.cover, library: a.library, albumArtist: a.albumArtist, year: a.year, releaseDate: a.releaseDate, genre: a.genre, label: a.label,
                         quality: a.quality)
        })
    }

    /// Albums grouped here, for servers without `/api/albums`.
    init(tracks: [Item]) {
        let grouped = Dictionary(grouping: tracks.filter { $0.album != nil }) {
            ($0.albumArtist ?? $0.artist ?? "Unknown Artist") + "\u{1}" + ($0.album ?? "")
        }
        self.init(albums: grouped.values.map { group in
            let sorted = group.sorted(by: byDiscAndTrack)
            let first = sorted[0]
            return Album(title: first.album ?? "", artist: first.albumArtist ?? first.artist ?? "Unknown Artist",
                         tracks: sorted, cover: first.id, library: first.library, albumArtist: first.albumArtist,
                         year: first.year, releaseDate: first.releaseDate,
                         genre: first.genre, label: first.label, quality: first.quality)
        })
    }

    private init(albums unsorted: [Album]) {
        albums = unsorted.sorted { a, b in
            let byArtist = a.artist.localizedStandardCompare(b.artist)
            return byArtist == .orderedSame ? a.title.localizedStandardCompare(b.title) == .orderedAscending : byArtist == .orderedAscending
        }
        artists = Dictionary(grouping: albums, by: \.artist)
            .map { name, albums in
                Artist(name: name, albums: albums.sorted { a, b in
                    (a.releaseDate ?? "~", a.title) < (b.releaseDate ?? "~", b.title)
                })
            }
            .sorted { $0.name.localizedStandardCompare($1.name) == .orderedAscending }
        var of: [Int: Album] = [:]
        for album in albums { for t in album.tracks { of[t.id] = album } }
        albumOfTrack = of
    }

    func album(of track: Item) -> Album? { albumOfTrack[track.id] }

    func artist(named name: String) -> Artist? { artists.first { $0.name == name } }
}
