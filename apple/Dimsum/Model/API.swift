import Foundation

struct Library: Decodable, Identifiable, Hashable {
    let name: String
    /// Films and episodes in it.
    let videos: Int
    let tracks: Int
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
    /// The track's own artist, features included.
    let artist: String?
    let album: String?
    /// Who the album is by; "Various Artists" for compilations.
    let albumArtist: String?
    /// YYYY, YYYY-MM or YYYY-MM-DD.
    let releaseDate: String?
    let genre: String?
    let label: String?
    let quality: Quality?
    let disc: Int?
    let track: Int?
    let duration: Double
    /// Seconds where playback stopped; 0 when not started or finished.
    var position: Double
    var watched: Bool
    /// Unix seconds when the server first added this item; 0 on older servers.
    let added: Int

    enum CodingKeys: String, CodingKey {
        case id, library, kind, title, year, show, season, episode, artist, album, disc, track, duration, position, watched, added
        case albumArtist = "album_artist", releaseDate = "release_date", genre, label, quality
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
        albumArtist = try c.decodeIfPresent(String.self, forKey: .albumArtist)
        releaseDate = try c.decodeIfPresent(String.self, forKey: .releaseDate)
        genre = try c.decodeIfPresent(String.self, forKey: .genre)
        label = try c.decodeIfPresent(String.self, forKey: .label)
        quality = try? c.decodeIfPresent(Quality.self, forKey: .quality)
        disc = try c.decodeIfPresent(Int.self, forKey: .disc)
        track = try c.decodeIfPresent(Int.self, forKey: .track)
        duration = try c.decode(Double.self, forKey: .duration)
        position = try c.decodeIfPresent(Double.self, forKey: .position) ?? 0
        watched = try c.decodeIfPresent(Bool.self, forKey: .watched) ?? false
        added = try c.decodeIfPresent(Int.self, forKey: .added) ?? 0
    }
}

/// A show entry from `GET /api/recent`.
struct RecentShow: Decodable, Hashable {
    let library: String
    let name: String
    let added: Int
    let latest: Int
    let cover: Int
    let seasons: Int
    let episodes: Int

    var ref: ShowRef { ShowRef(library: library, name: name) }

    var summary: String {
        seasons > 1 ? "\(seasons) Seasons" : "\(episodes) Episode\(episodes == 1 ? "" : "s")"
    }
}

/// An entry in `GET /api/recent`: either a movie or a show, newest first.
enum RecentEntry: Decodable, Identifiable, Hashable {
    case movie(Item)
    case show(RecentShow)

    var id: String {
        switch self {
        case .movie(let item): "movie:\(item.id)"
        case .show(let show): "show:\(show.library)/\(show.name)"
        }
    }

    private enum TypeKey: String, CodingKey { case type }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: TypeKey.self)
        switch try c.decode(String.self, forKey: .type) {
        case "movie": self = .movie(try Item(from: decoder))
        case "show": self = .show(try RecentShow(from: decoder))
        case let other:
            throw DecodingError.dataCorruptedError(forKey: .type, in: c, debugDescription: "Unknown recent type: \(other)")
        }
    }
}

enum ItemSort: String {
    case title
    case added
}

struct ItemPage {
    let items: [Item]
    let total: Int
}

/// How a track or album is encoded.
struct Quality: Decodable, Hashable {
    let codec: String
    let lossless: Bool
    let sampleRate: Int?
    let bitDepth: Int?
    /// Bits per second.
    let bitrate: Int?

    enum CodingKeys: String, CodingKey {
        case codec, lossless, sampleRate = "sample_rate", bitDepth = "bit_depth", bitrate
    }
}

/// An album as the server groups it: on album artist and title.
struct AlbumInfo: Decodable {
    let library: String?
    let album: String
    let albumArtist: String?
    /// The item whose picture is the cover.
    let cover: Int
    let year: Int?
    let releaseDate: String?
    let genre: String?
    let label: String?
    let quality: Quality?
    let trackIds: [Int]

    enum CodingKeys: String, CodingKey {
        case library, album, albumArtist = "album_artist", cover, year, releaseDate = "release_date", genre, label, quality,
             trackIds = "track_ids"
    }
}

struct AudioTrack: Decodable, Hashable, Identifiable {
    let index: Int
    let codec: String
    let channels: Int
    let language: String?
    /// The source format as people know it: "DTS-HD MA 7.1", "TrueHD 7.1 Atmos" (newer servers).
    var format: String?
    var id: Int { index }
}

struct VideoTrack: Decodable, Hashable {
    let width: Int
    let height: Int
}

struct Media: Decodable {
    let audio: [AudioTrack]
    var video: VideoTrack?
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
    /// Registered folders this viewer sees; only in the owner's editor.
    var libraries: [String]?
}

struct SignedIn: Decodable {
    let token: String
    let viewer: Viewer
}

struct ServerInfo: Decodable {
    let name: String
    /// No owner yet: this app creates one.
    let setup: Bool
    /// The server has moved here; the app follows once its sign-in works there.
    let movedTo: String?

    enum CodingKeys: String, CodingKey {
        case name, setup, movedTo = "moved_to"
    }
}

struct PlayInfo: Decodable {
    let mode: String
    let url: String
}

// MARK: IPTV

struct IptvSource: Decodable, Identifiable, Hashable {
    let id: Int
    let name: String
    let url: String
    let epgUrl: String?
    let refreshSecs: Int
    let enabled: Bool
    let lastRefreshed: Int?
    let lastError: String?
    let createdAt: Int
    let channelCount: Int

    enum CodingKeys: String, CodingKey {
        case id, name, url, enabled
        case epgUrl = "epg_url"
        case refreshSecs = "refresh_secs"
        case lastRefreshed = "last_refreshed"
        case lastError = "last_error"
        case createdAt = "created_at"
        case channelCount = "channel_count"
    }
}

struct IptvFilterSource: Decodable, Identifiable, Hashable {
    let id: Int
    let name: String
    let channelCount: Int

    enum CodingKeys: String, CodingKey {
        case id, name
        case channelCount = "channel_count"
    }
}

struct IptvFilters: Decodable, Hashable {
    let sources: [IptvFilterSource]
    let groups: [IptvGroup]
    let totalChannels: Int

    enum CodingKeys: String, CodingKey {
        case sources, groups
        case totalChannels = "total_channels"
    }
}

struct IptvGroup: Decodable, Identifiable, Hashable {
    let name: String
    let count: Int
    var id: String { name }
}

struct IptvChannelPage {
    let channels: [IptvChannel]
    let total: Int
}

struct IptvNow: Decodable, Hashable {
    let title: String
    let description: String
    let start: Int
    let stop: Int

    func progress(at date: Date = Date()) -> Double? {
        let duration = Double(stop - start)
        guard duration > 0 else { return nil }
        let elapsed = date.timeIntervalSince1970 - Double(start)
        return min(max(elapsed / duration, 0), 1)
    }

    var timeWindow: String {
        let s = Date(timeIntervalSince1970: Double(start))
        let e = Date(timeIntervalSince1970: Double(stop))
        let fmt = Date.FormatStyle(date: .omitted, time: .shortened)
        return "\(s.formatted(fmt)) – \(e.formatted(fmt))"
    }
}

struct IptvNext: Decodable, Hashable {
    let title: String
    let start: Int
    let stop: Int
}

struct IptvChannel: Decodable, Identifiable, Hashable {
    let id: Int
    let sourceId: Int
    let name: String
    let group: String
    let groups: [String]
    let logo: String
    let tvgId: String
    var favorite: Bool
    let now: IptvNow?
    let next: IptvNext?

    enum CodingKeys: String, CodingKey {
        case id, name, group, groups, logo, favorite, now, next
        case sourceId = "source_id"
        case tvgId = "tvg_id"
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decode(Int.self, forKey: .id)
        sourceId = try c.decode(Int.self, forKey: .sourceId)
        name = try c.decode(String.self, forKey: .name)
        group = try c.decodeIfPresent(String.self, forKey: .group) ?? ""
        if let decodedGroups = try c.decodeIfPresent([String].self, forKey: .groups) {
            groups = decodedGroups
        } else {
            groups = group.isEmpty ? [] : [group]
        }
        logo = try c.decodeIfPresent(String.self, forKey: .logo) ?? ""
        tvgId = try c.decodeIfPresent(String.self, forKey: .tvgId) ?? ""
        favorite = try c.decodeIfPresent(Bool.self, forKey: .favorite) ?? false
        now = try c.decodeIfPresent(IptvNow.self, forKey: .now)
        next = try c.decodeIfPresent(IptvNext.self, forKey: .next)
    }

    var logoURL: URL? {
        let trimmed = logo.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return nil }
        return URL(string: trimmed)
    }
}

struct IptvSourceCreate: Encodable {
    let name: String
    let url: String
    let epgUrl: String?
    let refreshSecs: Int?

    enum CodingKeys: String, CodingKey {
        case name, url
        case epgUrl = "epg_url"
        case refreshSecs = "refresh_secs"
    }
}

struct IptvSourceUpdate: Encodable {
    var name: String? = nil
    var url: String? = nil
    /// `.none` omits the field; `.some(nil)` clears it (`null`); `.some(url)` sets it.
    var epgUrl: String?? = nil
    var enabled: Bool? = nil
    var refreshSecs: Int? = nil

    enum CodingKeys: String, CodingKey {
        case name, url, enabled
        case epgUrl = "epg_url"
        case refreshSecs = "refresh_secs"
    }

    func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        try c.encodeIfPresent(name, forKey: .name)
        try c.encodeIfPresent(url, forKey: .url)
        if let epgUrl {
            if let value = epgUrl {
                try c.encode(value, forKey: .epgUrl)
            } else {
                try c.encodeNil(forKey: .epgUrl)
            }
        }
        try c.encodeIfPresent(enabled, forKey: .enabled)
        try c.encodeIfPresent(refreshSecs, forKey: .refreshSecs)
    }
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

    private func sendWithResponse(_ request: URLRequest, timeout: TimeInterval = 30) async throws -> (Data, HTTPURLResponse?) {
        var request = request
        request.timeoutInterval = timeout
        if let token { request.setValue("Bearer \(token)", forHTTPHeaderField: "Authorization") }
        let (data, response) = try await URLSession.shared.data(for: request)
        let http = response as? HTTPURLResponse
        if let http, !(200..<300).contains(http.statusCode) {
            if http.statusCode == 401, token != nil { signedOut?() }
            let message = (try? JSONDecoder().decode([String: String].self, from: data))?["error"]
            throw Failure.status(http.statusCode, message)
        }
        return (data, http)
    }

    private func send(_ request: URLRequest) async throws -> Data {
        try await sendWithResponse(request).0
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
        let libraries: [String]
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


    private func get<T: Decodable>(_ path: String) async throws -> T {
        try JSONDecoder().decode(T.self, from: await send(URLRequest(url: url(path))))
    }


    func libraries() async throws -> [Library] {
        try await get("/api/libraries")
    }

    /// Every registered folder on the server, for the owner's viewer editor;
    /// falls back to `libraries()` on older servers or if forbidden.
    func allLibraries() async throws -> [Library] {
        do {
            return try await get("/api/libraries?all=true")
        } catch let failure as API.Failure where failure.code == 401 {
            throw failure
        } catch {
            return try await libraries()
        }
    }

    func items(in library: Library) async throws -> [Item] {
        try await get("/api/libraries/\(escape(library.name))/items")
    }

    /// Paged items in a library; reads `X-Total-Count` (falling back to `items.count` on older servers).
    func itemsPage(in library: Library, limit: Int, offset: Int = 0, sort: ItemSort = .title) async throws -> ItemPage {
        let path = "/api/libraries/\(escape(library.name))/items?limit=\(limit)&offset=\(offset)&sort=\(sort.rawValue)"
        let (data, http) = try await sendWithResponse(URLRequest(url: url(path)))
        let items = try JSONDecoder().decode([Item].self, from: data)
        let total = http?.value(forHTTPHeaderField: "X-Total-Count").flatMap(Int.init) ?? items.count
        return ItemPage(items: items, total: total)
    }

    func recent(limit: Int = 20) async throws -> [RecentEntry] {
        try await get("/api/recent?limit=\(limit)")
    }

    /// The item as the server has it now, with its audio tracks.
    func detail(_ id: Int) async throws -> (Item, Media) {
        let data = try await send(URLRequest(url: url("/api/items/\(id)")))
        let decoder = JSONDecoder()
        return (try decoder.decode(Item.self, from: data), try decoder.decode(WithMedia.self, from: data).media)
    }

    /// Where to load a song from: the file itself, or AAC when Apple players can't open it.
    func play(_ item: Item) async throws -> URL {
        let info: PlayInfo = try await get("/api/items/\(item.id)/play")
        return url(info.url) // already carries the token
    }

    /// Audio this device takes beyond AAC, for DTS and TrueHD, which no Apple device decodes
    /// (#Dimsum/41). Apple TV: lossless FLAC with every channel, which it sends to the receiver as
    /// multichannel PCM. iPhone and iPad: Dolby Digital Plus 5.1, which AirPods render spatially.
    #if os(tvOS)
    static let audioCaps = "flac,eac3"
    #else
    static let audioCaps = "eac3"
    #endif

    /// Where to load a video from. Always HLS: Apple TV audio over AirPlay (buffered mode) runs dry
    /// with a progressive file after seeks and never recovers (#Dimsum/40). The server copies what it
    /// can and re-encodes only what HLS can't carry. `audio`: ffprobe index of the audio track.
    func playVideo(_ item: Item, audio: Int? = nil) async throws -> URL {
        let query = ["mode=hls", "audio_caps=\(Self.audioCaps)"] + (audio.map { ["audio=\($0)"] } ?? [])
        // The first play of a file the server hasn't indexed yet reads all of it to find the keyframes.
        let data = try await sendWithResponse(URLRequest(url: url("/api/items/\(item.id)/play?" + query.joined(separator: "&"))), timeout: 300).0
        let info = try JSONDecoder().decode(PlayInfo.self, from: data)
        return url(info.url) // already carries the token
    }

    func image(_ item: Item) -> URL {
        image(item.id)
    }

    /// `still`: a frame from the video even when the folder has a poster (older servers ignore it).
    func image(_ id: Int, still: Bool = false) -> URL {
        signed("/api/items/\(id)/image" + (still ? "?kind=still" : ""))
    }

    /// Albums in the folders this viewer sees, put together by the server.
    func albums() async throws -> [AlbumInfo] {
        try await get("/api/albums")
    }

    func favorites() async throws -> FavoritesList {
        try await get("/api/favorites")
    }

    func setFavorite(_ favorite: Favorite, _ on: Bool) async throws {
        var request = URLRequest(url: url("/api/favorites"))
        request.httpMethod = on ? "PUT" : "DELETE"
        request.setValue("application/json", forHTTPHeaderField: "Content-Type")
        request.httpBody = try JSONEncoder().encode(favorite)
        _ = try await send(request)
    }

    @discardableResult
    func saveProgress(_ item: Item, position: Double) async throws -> Item {
        try await send("PUT", "/api/items/\(item.id)/progress", ["position": position])
    }

    /// Playback trace for the server's log; see `PlaybackDiagnostics`.
    func postPlaybackDiagnostics(_ events: [DiagEvent]) async throws {
        var request = URLRequest(url: url("/api/diagnostics/playback"))
        request.httpMethod = "POST"
        request.setValue("application/json", forHTTPHeaderField: "Content-Type")
        request.httpBody = try JSONEncoder().encode(events)
        _ = try await send(request)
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

    // MARK: IPTV endpoints

    func iptvSources() async throws -> [IptvSource] {
        try await get("/api/iptv/sources")
    }

    func createIptvSource(_ body: IptvSourceCreate) async throws -> IptvSource {
        try await send("POST", "/api/iptv/sources", body)
    }

    func updateIptvSource(_ id: Int, _ body: IptvSourceUpdate) async throws -> IptvSource {
        try await send("PUT", "/api/iptv/sources/\(id)", body)
    }

    func deleteIptvSource(_ id: Int) async throws {
        var request = URLRequest(url: url("/api/iptv/sources/\(id)"))
        request.httpMethod = "DELETE"
        _ = try await send(request)
    }

    func refreshIptvSource(_ id: Int) async throws {
        var request = URLRequest(url: url("/api/iptv/sources/\(id)/refresh"))
        request.httpMethod = "POST"
        _ = try await send(request)
    }

    func iptvFilters(sourceId: Int? = nil) async throws -> IptvFilters {
        let path = sourceId.map { "/api/iptv/filters?source_id=\($0)" } ?? "/api/iptv/filters"
        do {
            return try await get(path)
        } catch let failure as API.Failure where failure.code == 404 {
            // Graceful fallback for older servers without /api/iptv/filters.
            let groups = try await iptvGroups(sourceId: sourceId)
            return IptvFilters(sources: [], groups: groups, totalChannels: groups.reduce(0) { $0 + $1.count })
        }
    }

    func iptvGroups(sourceId: Int? = nil) async throws -> [IptvGroup] {
        let path = sourceId.map { "/api/iptv/groups?source_id=\($0)" } ?? "/api/iptv/groups"
        return try await get(path)
    }

    /// Paged IPTV channels; reads `X-Total-Count` (falling back to `channels.count` on older servers).
    func iptvChannelsPage(
        group: String? = nil,
        query: String? = nil,
        sourceId: Int? = nil,
        favoritesOnly: Bool = false,
        limit: Int? = nil,
        offset: Int? = nil
    ) async throws -> IptvChannelPage {
        var items: [URLQueryItem] = []
        if let group, !group.isEmpty { items.append(URLQueryItem(name: "group", value: group)) }
        if let query, !query.isEmpty { items.append(URLQueryItem(name: "q", value: query)) }
        if let sourceId { items.append(URLQueryItem(name: "source_id", value: String(sourceId))) }
        if favoritesOnly { items.append(URLQueryItem(name: "favorites_only", value: "true")) }
        if let limit { items.append(URLQueryItem(name: "limit", value: String(limit))) }
        if let offset { items.append(URLQueryItem(name: "offset", value: String(offset))) }
        let path: String
        if items.isEmpty {
            path = "/api/iptv/channels"
        } else {
            var parts = URLComponents()
            parts.queryItems = items
            let q = parts.percentEncodedQuery?.replacingOccurrences(of: "+", with: "%2B") ?? ""
            path = "/api/iptv/channels?\(q)"
        }
        let (data, http) = try await sendWithResponse(URLRequest(url: url(path)))
        let channels = try JSONDecoder().decode([IptvChannel].self, from: data)
        let total = http?.value(forHTTPHeaderField: "X-Total-Count").flatMap(Int.init) ?? channels.count
        return IptvChannelPage(channels: channels, total: total)
    }

    func iptvChannels(group: String? = nil, query: String? = nil, sourceId: Int? = nil, favoritesOnly: Bool = false) async throws -> [IptvChannel] {
        try await iptvChannelsPage(group: group, query: query, sourceId: sourceId, favoritesOnly: favoritesOnly).channels
    }

    func setIptvFavorite(_ channelId: Int, _ on: Bool) async throws {
        var request = URLRequest(url: url("/api/iptv/channels/\(channelId)/favorite"))
        request.httpMethod = on ? "PUT" : "DELETE"
        _ = try await send(request)
    }

    func playIptvChannel(_ channelId: Int) async throws -> URL {
        let info: PlayInfo = try await get("/api/iptv/channels/\(channelId)/play")
        return url(info.url)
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
        case "track": [artist, album, year.map(String.init)].compactMap { $0 }.joined(separator: " · ")
        default: year.map(String.init)
        }
    }

    var durationText: String { Self.clock(duration) }

    /// Fraction watched, for progress bars; nil when not started.
    var progress: Double? {
        position > 0 && duration > 0 ? min(position / duration, 1) : nil
    }

    /// A release date as the tags give it: YYYY, YYYY-MM or YYYY-MM-DD.
    static func date(_ text: String) -> Date? {
        let parts = text.split(separator: "-").compactMap { Int($0) }
        guard let year = parts.first else { return nil }
        let c = DateComponents(year: year, month: parts.count > 1 ? parts[1] : 1, day: parts.count > 2 ? parts[2] : 1)
        return Calendar(identifier: .gregorian).date(from: c)
    }

    /// "12 March 2021", "September 2015" or "2018": only as precise as the tags.
    static func releaseText(_ text: String) -> String {
        guard let date = date(text) else { return text }
        let style: Date.FormatStyle = switch text.split(separator: "-").count {
        case 1: .dateTime.year()
        case 2: .dateTime.year().month(.wide)
        default: .dateTime.year().month(.wide).day()
        }
        return date.formatted(style)
    }

    /// "1 hr 5 min" or "48 min", for album lengths.
    static func length(_ seconds: Double) -> String {
        let minutes = max(Int((seconds / 60).rounded()), 1)
        return minutes >= 60 ? "\(minutes / 60) hr \(minutes % 60) min" : "\(minutes) min"
    }

    static func clock(_ seconds: Double) -> String {
        let total = Int(seconds.rounded())
        let (h, m, s) = (total / 3600, total / 60 % 60, total % 60)
        return h > 0 ? String(format: "%d:%02d:%02d", h, m, s) : String(format: "%d:%02d", m, s)
    }
}

extension Quality {
    /// "Hi-Res" past CD quality, "Lossless" at it, nil for lossy codecs.
    var tier: String? {
        guard lossless else { return nil }
        return (bitDepth ?? 16) > 16 || (sampleRate ?? 44100) > 48000 ? "Hi-Res" : "Lossless"
    }

    /// "24-bit/96 kHz" for lossless, "AAC 256 kbps" for lossy.
    var detail: String {
        let khz = sampleRate.map { ($0 % 1000 == 0 ? String($0 / 1000) : String(format: "%.1f", Double($0) / 1000)) + " kHz" }
        if lossless {
            return [bitDepth.map { "\($0)-bit" }, khz].compactMap { $0 }.joined(separator: "/")
        }
        let name = codec == "mixed" ? "Mixed" : codec.uppercased()
        return [name, bitrate.map { "\($0 / 1000) kbps" }].compactMap { $0 }.joined(separator: " ")
    }
}

private func languageName(_ code: String?) -> String? {
    code.flatMap { Locale.current.localizedString(forLanguageCode: $0) }
}

extension AudioTrack {
    /// "English · DTS-HD MA 7.1".
    var label: String {
        [languageName(language) ?? "Audio \(index)", formatName].joined(separator: " · ")
    }

    /// "DTS-HD MA 7.1"; older servers send no format, so "DTS 7.1" from the codec.
    var formatName: String {
        if let format, !format.isEmpty { return format }
        let layout = switch channels {
        case 1: "Mono"
        case 2: "Stereo"
        case 6: "5.1"
        case 8: "7.1"
        default: "\(channels) ch"
        }
        return "\(codec.uppercased()) \(layout)"
    }
}

extension VideoTrack {
    /// "4K", "1080p", "720p", "SD", by the frame's larger side so scope films still count.
    var resolution: String {
        switch (width, height) {
        case let (w, h) where w >= 3200 || h >= 1800: "4K"
        case let (w, h) where w >= 1700 || h >= 1000: "1080p"
        case let (w, h) where w >= 1200 || h >= 700: "720p"
        default: "SD"
        }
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
