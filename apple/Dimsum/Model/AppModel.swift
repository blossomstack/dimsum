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
            token = server.flatMap(Keychain.token(for:))
            viewer = nil
        }
    }

    /// This device's sign-in on `server`; nil shows the viewer picker.
    private(set) var token: String?
    /// Who is signed in, once the server has said.
    var viewer: Viewer?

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
        audio.stop()
    }

    /// An item's picture. Views showing it can still be drawn once more after the
    /// server is cleared (Change Server), so this never assumes one.
    func image(_ item: Item) -> URL {
        api?.image(item) ?? URL(string: "about:blank")!
    }
    let audio = AudioPlayer()
    var libraries: [Library] = []

    /// Bumped when playback progress may have changed, so lists reload.
    var progressVersion = 0

    /// Language code of the subtitles last picked; nil means off.
    var subtitleLanguage: String? {
        didSet { UserDefaults.standard.set(subtitleLanguage, forKey: Self.subtitleKey) }
    }

    /// Every track in the music libraries, loaded once.
    private(set) var music: MusicCatalog?

    init() {
        server = UserDefaults.standard.string(forKey: Self.serverKey).flatMap(URL.init(string:))
        token = server.flatMap(Keychain.token(for:))
        subtitleLanguage = UserDefaults.standard.string(forKey: Self.subtitleKey)
    }

    @MainActor
    func loadMusic(force: Bool = false) async {
        guard let api, force || music == nil else { return }
        var tracks: [Item] = []
        for lib in libraries where lib.tracks > 0 {
            tracks += ((try? await api.items(in: lib)) ?? []).filter { $0.kind == "track" }
        }
        music = MusicCatalog(tracks: tracks)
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
    let artist: String
    let tracks: [Item]
    var id: String { artist + "\u{1}" + title }
}

struct Artist: Hashable, Identifiable {
    let name: String
    let albums: [Album]
    var id: String { name }
    var tracks: [Item] { albums.flatMap(\.tracks) }
}

struct MusicCatalog {
    let albums: [Album]
    let artists: [Artist]

    init(tracks: [Item]) {
        let grouped = Dictionary(grouping: tracks) { ($0.artist ?? "Unknown Artist") + "\u{1}" + ($0.album ?? "Unknown Album") }
        albums = grouped.values.map { group in
            let sorted = group.sorted { ($0.disc ?? 0, $0.track ?? 0, $0.title) < ($1.disc ?? 0, $1.track ?? 0, $1.title) }
            return Album(title: sorted[0].album ?? "Unknown Album", artist: sorted[0].artist ?? "Unknown Artist", tracks: sorted)
        }
        .sorted { a, b in
            let byArtist = a.artist.localizedStandardCompare(b.artist)
            return byArtist == .orderedSame ? a.title.localizedStandardCompare(b.title) == .orderedAscending : byArtist == .orderedAscending
        }
        artists = Dictionary(grouping: albums, by: \.artist)
            .map { Artist(name: $0.key, albums: $0.value) }
            .sorted { $0.name.localizedStandardCompare($1.name) == .orderedAscending }
    }

    func album(of track: Item) -> Album? {
        albums.first { $0.tracks.contains { $0.id == track.id } }
    }
}
