import Foundation
import Observation

#if os(iOS)
enum IOSTab: Hashable {
    case home, browse, liveTV, music, search
}
#endif

@Observable
final class AppModel {
    private static let serverKey = "server"
    private static let subtitleKey = "subtitleLanguage"

    var server: URL? {
        didSet {
            UserDefaults.standard.set(server?.absoluteString, forKey: Self.serverKey)
            music = nil
            favorites.reset()
            resetVideos()
            resetIPTV()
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
    /// Number of pushed tvOS product pages currently hiding the pinned top nav bar.
    var tvNavHiddenCount = 0
    /// Bumped when focus moves down from the pinned tvOS nav bar onto Home.
    var homeFocusTrigger = 0
    /// Presents ProfileView as a sheet on iOS (keeps bottom TabView at ≤ 5 tabs).
    var showProfile = false
    #if os(iOS)
    /// Active bottom tab on iOS, used to decide whether the floating music mini-player is shown.
    var selectedIOSTab: IOSTab = .home

    /// Shows the floating mini-player on Home, Movies & Shows, and Live TV only while playing;
    /// on Music and Search it remains visible whenever a track is loaded so playback can resume.
    var showMiniPlayer: Bool {
        guard audio.current != nil else { return false }
        switch selectedIOSTab {
        case .music, .search:
            return true
        case .home, .browse, .liveTV:
            return audio.isPlaying
        }
    }
    #endif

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
        resetVideos()
        resetIPTV()
        libraries = []
        tvNavHiddenCount = 0
        showProfile = false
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
        resetVideos()
        resetIPTV()
        tvNavHiddenCount = 0
        showProfile = false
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
        still(item.id)
    }

    func still(_ id: Int) -> URL {
        api?.image(id, still: true) ?? URL(string: "about:blank")!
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

    /// Playback diagnostics, to isolate what breaks AirPlay audio on the Apple TV (Profile > Playback diagnostics).
    /// Defaults are the normal behaviour.
    var streamViaHLS: Bool {
        didSet { UserDefaults.standard.set(streamViaHLS, forKey: "diag.streamViaHLS") }
    }
    var matchFrameRate: Bool {
        didSet { UserDefaults.standard.set(matchFrameRate, forKey: "diag.matchFrameRate") }
    }
    var audioTap: Bool {
        didSet { UserDefaults.standard.set(audioTap, forKey: "diag.audioTap") }
    }
    /// On: video asks for the `.default` route-sharing policy instead of keeping whatever the system
    /// gave the session (tvOS reports `longFormAudio` with AirPlay speakers).
    var defaultRoutePolicy: Bool {
        didSet { UserDefaults.standard.set(defaultRoutePolicy, forKey: "diag.defaultRoutePolicy") }
    }

    /// Every track in the music libraries, loaded once.
    private(set) var music: MusicCatalog?

    /// Live TV / IPTV state.
    static let iptvPageSize = 80
    private(set) var iptvSources: [IptvSource] = []
    private(set) var iptvFilterSources: [IptvFilterSource] = []
    private(set) var iptvGroups: [IptvGroup] = []
    private(set) var iptvTotalAllChannels = 0
    private(set) var iptvChannels: [IptvChannel] = []
    private(set) var iptvTotalChannels = 0
    private(set) var iptvFavoriteChannels: [IptvChannel] = []
    private(set) var iptvSupported = true
    private(set) var iptvLoaded = false
    private(set) var isLoadingIPTVChannels = false
    private(set) var isLoadingMoreIPTV = false
    private(set) var iptvError: String?

    @ObservationIgnored private var iptvActiveSourceId: Int?
    @ObservationIgnored private var iptvActiveGroup: String?
    @ObservationIgnored private var iptvActiveQuery = ""
    @ObservationIgnored private var iptvActiveFavoritesOnly = false
    @ObservationIgnored private var iptvQueryGeneration = 0

    var hasLiveTV: Bool {
        iptvSupported && (iptvTotalAllChannels > 0 || !iptvChannels.isEmpty || !iptvFilterSources.isEmpty || iptvSources.contains(where: \.enabled))
    }

    var hasMoreIPTVChannels: Bool {
        iptvChannels.count < iptvTotalChannels
    }

    var hasSyncingIptvSource: Bool {
        iptvSources.contains { $0.enabled && $0.lastRefreshed == nil && $0.lastError == nil }
    }

    private func resetIPTV() {
        iptvSources = []
        iptvFilterSources = []
        iptvGroups = []
        iptvTotalAllChannels = 0
        iptvChannels = []
        iptvTotalChannels = 0
        iptvFavoriteChannels = []
        iptvSupported = true
        iptvLoaded = false
        isLoadingIPTVChannels = false
        isLoadingMoreIPTV = false
        iptvError = nil
        iptvActiveSourceId = nil
        iptvActiveGroup = nil
        iptvActiveQuery = ""
        iptvActiveFavoritesOnly = false
        iptvQueryGeneration += 1
    }

    @MainActor
    func loadIPTV(includeSources: Bool = false) async {
        guard let api, token != nil else { return }
        iptvError = nil
        let generation = iptvQueryGeneration + 1
        iptvQueryGeneration = generation
        let sourceId = iptvActiveSourceId
        let group = iptvActiveGroup
        let query = iptvActiveQuery
        let favoritesOnly = iptvActiveFavoritesOnly
        do {
            async let filtersTask = api.iptvFilters(sourceId: sourceId)
            async let channelsTask = api.iptvChannelsPage(
                group: group,
                query: query.isEmpty ? nil : query,
                sourceId: sourceId,
                favoritesOnly: favoritesOnly,
                limit: Self.iptvPageSize,
                offset: 0
            )
            async let favoritesTask = api.iptvChannelsPage(
                sourceId: sourceId,
                favoritesOnly: true,
                limit: Self.iptvPageSize,
                offset: 0
            )
            let (filters, page, favPage) = try await (filtersTask, channelsTask, favoritesTask)
            guard generation == iptvQueryGeneration else { return }
            iptvSupported = true
            iptvFilterSources = filters.sources
            iptvGroups = filters.groups
            if sourceId == nil {
                iptvTotalAllChannels = max(filters.totalChannels, page.total)
            } else {
                iptvTotalAllChannels = filters.sources.reduce(0) { $0 + $1.channelCount }
            }
            iptvChannels = page.channels
            iptvTotalChannels = page.total
            iptvFavoriteChannels = favPage.channels
            iptvLoaded = true
        } catch let failure as API.Failure where failure.code == 404 {
            iptvSupported = false
            iptvFilterSources = []
            iptvGroups = []
            iptvTotalAllChannels = 0
            iptvChannels = []
            iptvTotalChannels = 0
            iptvFavoriteChannels = []
            iptvSources = []
            iptvLoaded = true
            return
        } catch {
            guard generation == iptvQueryGeneration else { return }
            iptvError = error.localizedDescription
            iptvLoaded = true
        }
        if includeSources || viewer?.owner == true {
            await loadIPTVSources()
        }
    }

    @MainActor
    func loadIPTVFilters(sourceId: Int?) async {
        guard let api, token != nil else { return }
        do {
            let filters = try await api.iptvFilters(sourceId: sourceId)
            iptvSupported = true
            iptvFilterSources = filters.sources
            iptvGroups = filters.groups
            if sourceId == nil {
                iptvTotalAllChannels = max(filters.totalChannels, iptvTotalAllChannels)
            } else {
                iptvTotalAllChannels = filters.sources.reduce(0) { $0 + $1.channelCount }
            }
        } catch let failure as API.Failure where failure.code == 404 {
            iptvSupported = false
        } catch {
            // Keep existing filter state on transient error.
        }
    }

    @MainActor
    func loadIPTVChannels(
        sourceId: Int? = nil,
        group: String? = nil,
        query: String = "",
        favoritesOnly: Bool = false
    ) async {
        guard let api, token != nil else { return }
        iptvActiveSourceId = sourceId
        iptvActiveGroup = group
        iptvActiveQuery = query
        iptvActiveFavoritesOnly = favoritesOnly
        let generation = iptvQueryGeneration + 1
        iptvQueryGeneration = generation
        isLoadingIPTVChannels = true
        iptvError = nil
        defer {
            if generation == iptvQueryGeneration {
                isLoadingIPTVChannels = false
            }
        }
        do {
            let page = try await api.iptvChannelsPage(
                group: group,
                query: query.isEmpty ? nil : query,
                sourceId: sourceId,
                favoritesOnly: favoritesOnly,
                limit: Self.iptvPageSize,
                offset: 0
            )
            guard generation == iptvQueryGeneration else { return }
            iptvChannels = page.channels
            iptvTotalChannels = page.total
            iptvLoaded = true
        } catch let failure as API.Failure where failure.code == 404 {
            iptvSupported = false
        } catch {
            guard generation == iptvQueryGeneration else { return }
            iptvError = error.localizedDescription
        }
    }

    @MainActor
    func refreshIPTVFavorites(sourceId: Int? = nil) async {
        guard let api, token != nil else { return }
        if let favPage = try? await api.iptvChannelsPage(
            sourceId: sourceId,
            favoritesOnly: true,
            limit: Self.iptvPageSize,
            offset: 0
        ) {
            iptvFavoriteChannels = favPage.channels
        }
    }

    @MainActor
    func loadMoreChannels() async {
        guard let api, token != nil, !isLoadingMoreIPTV, !isLoadingIPTVChannels, hasMoreIPTVChannels else { return }
        let generation = iptvQueryGeneration
        let offset = iptvChannels.count
        let sourceId = iptvActiveSourceId
        let group = iptvActiveGroup
        let query = iptvActiveQuery
        let favoritesOnly = iptvActiveFavoritesOnly
        isLoadingMoreIPTV = true
        defer { isLoadingMoreIPTV = false }
        do {
            let page = try await api.iptvChannelsPage(
                group: group,
                query: query.isEmpty ? nil : query,
                sourceId: sourceId,
                favoritesOnly: favoritesOnly,
                limit: Self.iptvPageSize,
                offset: offset
            )
            guard generation == iptvQueryGeneration else { return }
            if page.channels.isEmpty {
                iptvTotalChannels = iptvChannels.count
            } else {
                let existing = Set(iptvChannels.map(\.id))
                iptvChannels += page.channels.filter { !existing.contains($0.id) }
                iptvTotalChannels = page.total
            }
        } catch {
            // Keep existing pages on transient error.
        }
    }

    @MainActor
    func loadIPTVSources() async {
        guard let api, token != nil, viewer?.owner == true else { return }
        do {
            iptvSources = try await api.iptvSources()
            iptvSupported = true
        } catch let failure as API.Failure where failure.code == 404 {
            iptvSupported = false
            iptvSources = []
        } catch {
            // Keep existing sources on transient error.
        }
    }

    @MainActor
    func toggleIptvFavorite(_ channel: IptvChannel) {
        guard let api else { return }
        let target = !channel.favorite
        var updated = channel
        updated.favorite = target

        if let idx = iptvChannels.firstIndex(where: { $0.id == channel.id }) {
            if !target && iptvActiveFavoritesOnly {
                iptvChannels.remove(at: idx)
                iptvTotalChannels = max(0, iptvTotalChannels - 1)
            } else {
                iptvChannels[idx].favorite = target
            }
        }
        if target {
            if let idx = iptvFavoriteChannels.firstIndex(where: { $0.id == channel.id }) {
                iptvFavoriteChannels[idx].favorite = true
            } else {
                iptvFavoriteChannels.append(updated)
            }
        } else {
            iptvFavoriteChannels.removeAll { $0.id == channel.id }
        }

        Task {
            do {
                try await api.setIptvFavorite(channel.id, target)
            } catch {
                if let idx = iptvChannels.firstIndex(where: { $0.id == channel.id }) {
                    iptvChannels[idx].favorite = !target
                }
                if target {
                    iptvFavoriteChannels.removeAll { $0.id == channel.id }
                } else if !iptvFavoriteChannels.contains(where: { $0.id == channel.id }) {
                    var restored = channel
                    restored.favorite = true
                    iptvFavoriteChannels.append(restored)
                }
            }
        }
    }

    /// Every film and episode loaded so far from the video libraries; reloaded when progress changes.
    private(set) var videos: VideoCatalog?
    /// Recently added films and shows from `/api/recent`; nil if not yet loaded or unsupported (404).
    private(set) var recent: [RecentEntry]?
    /// Items in progress from `/api/continue`.
    private(set) var continueWatching: [Item] = []
    /// True when at least one video library still has more pages to load.
    private(set) var hasMoreVideos = false
    private(set) var isLoadingMoreVideos = false

    private static let videoPageSize = 200
    @ObservationIgnored private var videoItems: [Item] = []
    @ObservationIgnored private var libraryOffsets: [String: Int] = [:]
    @ObservationIgnored private var libraryTotals: [String: Int] = [:]

    private func resetVideos() {
        videos = nil
        recent = nil
        continueWatching = []
        hasMoreVideos = false
        isLoadingMoreVideos = false
        videoItems = []
        libraryOffsets = [:]
        libraryTotals = [:]
    }

    @MainActor
    func loadContinueWatching() async {
        guard let api else { return }
        if let items = try? await api.continueWatching() {
            continueWatching = items
        }
    }

    @MainActor
    func loadRecent(limit: Int = 20) async {
        guard let api else { return }
        do {
            recent = try await api.recent(limit: limit)
        } catch let error as API.Failure where error.code == 404 {
            // Older server without /api/recent: Home falls back to VideoCatalog.recentlyAdded.
            recent = nil
        } catch {
            // Transient network error: keep any previously loaded entries.
        }
    }

    @MainActor
    func loadVideos() async {
        guard let api else { return }
        var items: [Item] = []
        var offsets: [String: Int] = [:]
        var totals: [String: Int] = [:]
        for lib in libraries where lib.videos > 0 {
            if let page = try? await api.itemsPage(in: lib, limit: Self.videoPageSize, offset: 0, sort: .title) {
                items += page.items
                offsets[lib.name] = page.items.count
                totals[lib.name] = page.total
            }
        }
        videoItems = items
        libraryOffsets = offsets
        libraryTotals = totals
        hasMoreVideos = offsets.contains { $0.value < (totals[$0.key] ?? 0) }
        videos = VideoCatalog(items: items)
    }

    @MainActor
    func loadMoreVideos() async {
        guard let api, !isLoadingMoreVideos, hasMoreVideos else { return }
        isLoadingMoreVideos = true
        defer { isLoadingMoreVideos = false }
        for lib in libraries where lib.videos > 0 {
            let offset = libraryOffsets[lib.name] ?? 0
            let total = libraryTotals[lib.name] ?? 0
            guard offset < total else { continue }
            guard let page = try? await api.itemsPage(in: lib, limit: Self.videoPageSize, offset: offset, sort: .title) else { break }
            if page.items.isEmpty {
                libraryTotals[lib.name] = offset
            } else {
                let existing = Set(videoItems.map(\.id))
                videoItems += page.items.filter { !existing.contains($0.id) }
                libraryOffsets[lib.name] = offset + page.items.count
                libraryTotals[lib.name] = page.total
            }
            break
        }
        hasMoreVideos = libraryOffsets.contains { $0.value < (libraryTotals[$0.key] ?? 0) }
        videos = VideoCatalog(items: videoItems)
    }

    /// Looks up a show in the loaded catalog, falling back to search if its page hasn't been loaded yet.
    @MainActor
    func loadShow(_ ref: ShowRef) async -> Show? {
        if let existing = videos?.show(ref) { return existing }
        guard let api, let found = try? await api.search(ref.name) else { return nil }
        let eps = found
            .filter { $0.kind == "episode" && $0.library == ref.library && $0.show == ref.name }
            .sorted { ($0.season ?? 0, $0.episode ?? 0, $0.title) < ($1.season ?? 0, $1.episode ?? 0, $1.title) }
        return eps.isEmpty ? nil : Show(ref: ref, episodes: eps)
    }

    init() {
        let defaults = UserDefaults.standard
        streamViaHLS = defaults.bool(forKey: "diag.streamViaHLS")
        matchFrameRate = defaults.object(forKey: "diag.matchFrameRate") as? Bool ?? true
        audioTap = defaults.object(forKey: "diag.audioTap") as? Bool ?? true
        defaultRoutePolicy = defaults.bool(forKey: "diag.defaultRoutePolicy")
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

    /// Re-fetches the viewer's visible libraries and refreshes all catalogs immediately.
    @MainActor
    func reloadLibraries() async {
        guard let api, token != nil else { return }
        guard let found = try? await api.libraries() else { return }
        libraries = found
        #if os(iOS)
        let hasVideo = found.contains { $0.videos > 0 }
        let hasMusic = found.contains { $0.tracks > 0 }
        if !hasVideo && (selectedIOSTab == .home || selectedIOSTab == .browse) {
            selectedIOSTab = hasLiveTV ? .liveTV : (hasMusic ? .music : .search)
        } else if !hasMusic && selectedIOSTab == .music {
            selectedIOSTab = hasVideo ? .home : (hasLiveTV ? .liveTV : .search)
        }
        #endif
        resetVideos()
        music = nil
        favorites.reset()

        async let contTask: Void = loadContinueWatching()
        async let recentTask: Void = loadRecent(limit: 20)
        async let videosTask: Void = loadVideos()
        async let favTask: Void = loadFavorites()
        if found.contains(where: { $0.tracks > 0 }) {
            async let musicTask: Void = loadMusic(force: true)
            _ = await (contTask, recentTask, videosTask, favTask, musicTask)
        } else {
            _ = await (contTask, recentTask, videosTask, favTask)
        }
        progressVersion += 1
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
