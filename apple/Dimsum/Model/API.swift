import Foundation

struct Library: Decodable, Identifiable, Hashable {
    enum Kind: String, Decodable { case movies, shows, music }
    let name: String
    let kind: Kind
    let count: Int
    var id: String { name }
}

struct Item: Decodable, Identifiable, Hashable {
    let id: Int
    let library: String
    let kind: String
    let title: String
    let year: Int?
    let show: String?
    let season: Int?
    let episode: Int?
    let artist: String?
    let album: String?
    let disc: Int?
    let track: Int?
    let duration: Double
    /// Seconds where playback stopped; 0 when not started or finished.
    var position: Double
    var watched: Bool

    enum CodingKeys: String, CodingKey {
        case id, library, kind, title, year, show, season, episode, artist, album, disc, track, duration, position, watched
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decode(Int.self, forKey: .id)
        library = try c.decode(String.self, forKey: .library)
        kind = try c.decode(String.self, forKey: .kind)
        title = try c.decode(String.self, forKey: .title)
        year = try c.decodeIfPresent(Int.self, forKey: .year)
        show = try c.decodeIfPresent(String.self, forKey: .show)
        season = try c.decodeIfPresent(Int.self, forKey: .season)
        episode = try c.decodeIfPresent(Int.self, forKey: .episode)
        artist = try c.decodeIfPresent(String.self, forKey: .artist)
        album = try c.decodeIfPresent(String.self, forKey: .album)
        disc = try c.decodeIfPresent(Int.self, forKey: .disc)
        track = try c.decodeIfPresent(Int.self, forKey: .track)
        duration = try c.decode(Double.self, forKey: .duration)
        position = try c.decodeIfPresent(Double.self, forKey: .position) ?? 0
        watched = try c.decodeIfPresent(Bool.self, forKey: .watched) ?? false
    }
}

struct AudioTrack: Decodable, Hashable, Identifiable {
    let index: Int
    let codec: String
    let channels: Int
    let language: String?
    var id: Int { index }
}

struct Media: Decodable {
    let audio: [AudioTrack]
}

private struct WithMedia: Decodable {
    let media: Media
}

struct Subtitle: Decodable, Hashable, Identifiable {
    let id: String
    let language: String?
    let title: String?
    let forced: Bool
}

struct Viewer: Codable, Identifiable, Hashable {
    let id: Int
    let name: String
    let owner: Bool
    /// Signing in asks for a PIN (or the owner's code).
    let locked: Bool
    var folders: [Folder]?
}

struct Folder: Codable, Hashable {
    let library: String
    /// Inside the library, folders joined with "/"; empty for all of it.
    let path: String
}

struct SignedIn: Decodable {
    let token: String
    let viewer: Viewer
}

struct ServerInfo: Decodable {
    let name: String
    /// No owner yet: this app creates one.
    let setup: Bool
}

struct PlayInfo: Decodable {
    let mode: String
    let url: String
}

/// Talks to one Dimsum server as one signed-in viewer (or nobody yet).
struct API {
    let base: URL
    var token: String?
    /// Called when the server no longer accepts the token.
    var signedOut: (@Sendable () -> Void)?

    enum Failure: LocalizedError {
        case status(Int, String?)
        var errorDescription: String? {
            switch self {
            case .status(_, let message?): message.prefix(1).uppercased() + message.dropFirst() + "."
            case .status(let code, nil): "The server answered \(code)."
            }
        }
        var code: Int { if case .status(let c, _) = self { c } else { 0 } }
    }

    func url(_ path: String) -> URL {
        URL(string: path, relativeTo: base)!.absoluteURL
    }

    /// For players and image loaders, which can't send the sign-in header.
    func signed(_ path: String) -> URL {
        guard let token else { return url(path) }
        return url(path + (path.contains("?") ? "&" : "?") + "t=" + token)
    }

    private func send(_ request: URLRequest) async throws -> Data {
        var request = request
        request.timeoutInterval = 30
        if let token { request.setValue("Bearer \(token)", forHTTPHeaderField: "Authorization") }
        let (data, response) = try await URLSession.shared.data(for: request)
        if let http = response as? HTTPURLResponse, !(200..<300).contains(http.statusCode) {
            if http.statusCode == 401, token != nil { signedOut?() }
            let message = (try? JSONDecoder().decode([String: String].self, from: data))?["error"]
            throw Failure.status(http.statusCode, message)
        }
        return data
    }

    private func send<T: Decodable>(_ method: String, _ path: String, _ body: some Encodable) async throws -> T {
        var request = URLRequest(url: url(path))
        request.httpMethod = method
        request.setValue("application/json", forHTTPHeaderField: "Content-Type")
        request.httpBody = try JSONEncoder().encode(body)
        return try JSONDecoder().decode(T.self, from: await send(request))
    }

    func serverInfo() async throws -> ServerInfo {
        try await get("/api/server")
    }

    func setup(name: String, code: String) async throws -> SignedIn {
        try await send("POST", "/api/setup", ["name": name, "password": code])
    }

    func viewers() async throws -> [Viewer] {
        try await get("/api/viewers")
    }

    func login(_ viewer: Viewer, secret: String?) async throws -> SignedIn {
        struct Body: Encodable { let viewer: Int; let secret: String? }
        return try await send("POST", "/api/login", Body(viewer: viewer.id, secret: secret))
    }

    func logout() async {
        var request = URLRequest(url: url("/api/logout"))
        request.httpMethod = "POST"
        _ = try? await send(request)
    }

    func me() async throws -> Viewer {
        try await get("/api/me")
    }

    func viewer(_ id: Int) async throws -> Viewer {
        try await get("/api/viewers/\(id)")
    }

    struct ViewerChange: Encodable {
        let name: String
        /// nil keeps the PIN; "" removes it. For the owner, a new code.
        let pin: String?
        let folders: [Folder]
    }

    func createViewer(_ change: ViewerChange) async throws -> Viewer {
        try await send("POST", "/api/viewers", change)
    }

    func updateViewer(_ id: Int, _ change: ViewerChange) async throws -> Viewer {
        try await send("PUT", "/api/viewers/\(id)", change)
    }

    func deleteViewer(_ id: Int) async throws {
        var request = URLRequest(url: url("/api/viewers/\(id)"))
        request.httpMethod = "DELETE"
        _ = try await send(request)
    }

    /// Folders directly inside `path` of a library.
    func folders(in library: String, path: String) async throws -> [String] {
        var parts = URLComponents()
        parts.queryItems = [URLQueryItem(name: "path", value: path)]
        return try await get("/api/libraries/\(escape(library))/folders?\(parts.percentEncodedQuery ?? "")")
    }

    private func get<T: Decodable>(_ path: String) async throws -> T {
        try JSONDecoder().decode(T.self, from: await send(URLRequest(url: url(path))))
    }


    func libraries() async throws -> [Library] {
        try await get("/api/libraries")
    }

    func items(in library: Library) async throws -> [Item] {
        try await get("/api/libraries/\(escape(library.name))/items")
    }

    /// The item as the server has it now, with its audio tracks.
    func detail(_ id: Int) async throws -> (Item, Media) {
        let data = try await send(URLRequest(url: url("/api/items/\(id)")))
        let decoder = JSONDecoder()
        return (try decoder.decode(Item.self, from: data), try decoder.decode(WithMedia.self, from: data).media)
    }

    func play(_ item: Item, audio: Int? = nil) async throws -> URL {
        let query = audio.map { "?audio=\($0)" } ?? ""
        let info: PlayInfo = try await get("/api/items/\(item.id)/play\(query)")
        return url(info.url) // already carries the token
    }

    func image(_ item: Item) -> URL {
        signed("/api/items/\(item.id)/image")
    }

    @discardableResult
    func saveProgress(_ item: Item, position: Double) async throws -> Item {
        try await send("PUT", "/api/items/\(item.id)/progress", ["position": position])
    }

    @discardableResult
    func setWatched(_ item: Item, _ watched: Bool) async throws -> Item {
        try await send("PUT", "/api/items/\(item.id)/progress", ["watched": watched])
    }

    /// Starts a rescan of every library; it runs on after this returns.
    func scan() async throws {
        var request = URLRequest(url: url("/api/scan"))
        request.httpMethod = "POST"
        _ = try await send(request)
    }

    func continueWatching() async throws -> [Item] {
        try await get("/api/continue")
    }

    func search(_ query: String) async throws -> [Item] {
        var parts = URLComponents()
        parts.queryItems = [URLQueryItem(name: "q", value: query)]
        let q = parts.percentEncodedQuery?.replacingOccurrences(of: "+", with: "%2B") ?? ""
        return try await get("/api/search?\(q)")
    }

    func subtitles(_ item: Item) async throws -> [Subtitle] {
        try await get("/api/items/\(item.id)/subtitles")
    }

    func subtitleText(_ item: Item, _ sub: Subtitle) async throws -> String {
        let data = try await send(URLRequest(url: url("/api/items/\(item.id)/subtitles/\(sub.id).vtt")))
        return String(decoding: data, as: UTF8.self)
    }

    private func escape(_ s: String) -> String {
        s.addingPercentEncoding(withAllowedCharacters: .urlPathAllowed.subtracting(["/"])) ?? s
    }
}

extension Item {
    var isVideo: Bool { kind != "track" }

    var subtitle: String? {
        switch kind {
        case "episode":
            if let s = season, let e = episode { return "S\(s) E\(e)" }
            return show
        case "track":
            return artist
        default:
            return year.map(String.init)
        }
    }

    /// "Show · S1 E2" for an episode, "Artist · Album" for a track, the year for a film.
    var context: String? {
        switch kind {
        case "episode": [show, subtitle].compactMap { $0 }.joined(separator: " · ")
        case "track": [artist, album].compactMap { $0 }.joined(separator: " · ")
        default: year.map(String.init)
        }
    }

    var durationText: String { Self.clock(duration) }

    /// Fraction watched, for progress bars; nil when not started.
    var progress: Double? {
        position > 0 && duration > 0 ? min(position / duration, 1) : nil
    }

    static func clock(_ seconds: Double) -> String {
        let total = Int(seconds.rounded())
        let (h, m, s) = (total / 3600, total / 60 % 60, total % 60)
        return h > 0 ? String(format: "%d:%02d:%02d", h, m, s) : String(format: "%d:%02d", m, s)
    }
}

private func languageName(_ code: String?) -> String? {
    code.flatMap { Locale.current.localizedString(forLanguageCode: $0) }
}

extension AudioTrack {
    var label: String {
        let layout = switch channels {
        case 1: "Mono"
        case 2: "Stereo"
        case 6: "5.1"
        case 8: "7.1"
        default: "\(channels) ch"
        }
        return [languageName(language) ?? "Audio \(index)", layout, codec.uppercased()].joined(separator: " · ")
    }
}

extension Subtitle {
    var label: String {
        var parts = [languageName(language) ?? title ?? "Subtitles"]
        if let title, language != nil { parts.append(title) }
        if forced { parts.append("Forced") }
        return parts.joined(separator: " · ")
    }
}
