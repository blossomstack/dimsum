import Foundation
import Observation

/// Something the viewer can mark with a heart, named as the server names it.
enum Favorite: Hashable, Encodable {
    /// A film, episode or track.
    case item(Int)
    case show(library: String, name: String)
    /// No library: the album in any folder.
    case album(library: String?, albumArtist: String?, album: String)
    case artist(String)

    /// Names compare ignoring case, as the server groups them.
    var key: String {
        switch self {
        case .item(let id): "item:\(id)"
        case .show(let library, let name): "show:\(library)\u{1}\(name.lowercased())"
        case .album(_, let artist, let album): "album:\((artist ?? "").lowercased())\u{1}\(album.lowercased())"
        case .artist(let name): "artist:\(name.lowercased())"
        }
    }

    private enum Keys: String, CodingKey { case type, id, library, name, albumArtist = "album_artist", album }

    func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: Keys.self)
        switch self {
        case .item(let id):
            try c.encode("item", forKey: .type)
            try c.encode(id, forKey: .id)
        case .show(let library, let name):
            try c.encode("show", forKey: .type)
            try c.encode(library, forKey: .library)
            try c.encode(name, forKey: .name)
        case .album(let library, let artist, let album):
            try c.encode("album", forKey: .type)
            try c.encodeIfPresent(library, forKey: .library)
            try c.encodeIfPresent(artist, forKey: .albumArtist)
            try c.encode(album, forKey: .album)
        case .artist(let name):
            try c.encode("artist", forKey: .type)
            try c.encode(name, forKey: .name)
        }
    }
}

/// `GET /api/favorites`: each group newest first.
struct FavoritesList: Decodable {
    struct Show: Decodable { let library: String; let name: String; let cover: Int }
    struct Artist: Decodable { let name: String }

    let movies: [Item]
    let episodes: [Item]
    let tracks: [Item]
    let shows: [Show]
    let albums: [AlbumInfo]
    let artists: [Artist]
}

/// The signed-in viewer's favorites: the one place every heart reads from.
/// Changes show at once and are undone if the server refuses them.
@Observable
final class Favorites {
    /// Keys, newest first.
    private(set) var order: [String] = []
    private var entries: [String: Favorite] = [:]
    /// Favorite films, episodes and tracks, to show without looking them up.
    private(set) var items: [Int: Item] = [:]
    /// Show key to the episode whose picture stands for it.
    private(set) var showCovers: [String: Int] = [:]
    /// Bumped by every change, so a load that started before one doesn't undo it.
    @ObservationIgnored private var generation = 0

    func contains(_ f: Favorite) -> Bool { entries[f.key] != nil }

    /// Where a favorite ranks, newest first; nil when it isn't one.
    func rank(_ f: Favorite) -> Int? { order.firstIndex(of: f.key) }

    func reset() {
        generation += 1
        order = []
        entries = [:]
        items = [:]
        showCovers = [:]
    }

    /// Marks or unmarks it now, then tells the server; `item` and `cover` let lists show it straight away.
    @MainActor
    func set(_ f: Favorite, _ on: Bool, api: API?, item: Item? = nil, cover: Int? = nil) {
        guard let api, contains(f) != on else { return }
        generation += 1
        let key = f.key
        let sent = entries[key] ?? f
        let at = order.firstIndex(of: key)
        if on { add(f, item: item, cover: cover) } else { remove(key) }
        Task { @MainActor in
            do { try await api.setFavorite(sent, on) }
            catch {
                guard contains(f) == on else { return }
                if on { remove(key) } else {
                    add(sent, item: item, cover: cover)
                    if let at, at < order.count { order.removeFirst(); order.insert(key, at: at) }
                }
            }
        }
    }

    @MainActor
    func toggle(_ f: Favorite, api: API?, item: Item? = nil, cover: Int? = nil) {
        set(f, !contains(f), api: api, item: item, cover: cover)
    }

    @MainActor
    func load(api: API) async {
        let started = generation
        guard let list = try? await api.favorites(), started == generation else { return }
        var order: [String] = [], entries: [String: Favorite] = [:], items: [Int: Item] = [:], covers: [String: Int] = [:]
        func put(_ f: Favorite) {
            guard entries[f.key] == nil else { return }
            entries[f.key] = f
            order.append(f.key)
        }
        for it in list.movies + list.episodes + list.tracks {
            put(.item(it.id))
            items[it.id] = it
        }
        for s in list.shows {
            let f = Favorite.show(library: s.library, name: s.name)
            put(f)
            covers[f.key] = s.cover
        }
        for a in list.albums { put(.album(library: a.library, albumArtist: a.albumArtist, album: a.album)) }
        for a in list.artists { put(.artist(a.name)) }
        self.order = order
        self.entries = entries
        self.items = items
        self.showCovers = covers
    }

    /// Favorite items of one kind ("movie", "episode", "track"), newest first.
    func items(_ kind: String) -> [Item] {
        order.compactMap { key in
            guard case .item(let id)? = entries[key], let it = items[id], it.kind == kind else { return nil }
            return it
        }
    }

    /// Favorite shows with the episode picturing each, newest first.
    var shows: [(show: ShowRef, cover: Int?)] {
        order.compactMap { key in
            guard case .show(let library, let name)? = entries[key] else { return nil }
            return (ShowRef(library: library, name: name), showCovers[key])
        }
    }

    private func add(_ f: Favorite, item: Item?, cover: Int?) {
        entries[f.key] = f
        order.removeAll { $0 == f.key }
        order.insert(f.key, at: 0)
        if let item { items[item.id] = item }
        if let cover { showCovers[f.key] = cover }
    }

    private func remove(_ key: String) {
        entries[key] = nil
        order.removeAll { $0 == key }
    }
}

extension Album {
    var favorite: Favorite { .album(library: library, albumArtist: albumArtist, album: title) }
}

extension Artist {
    var favorite: Favorite { .artist(name) }
}

extension ShowRef {
    var favorite: Favorite { .show(library: library, name: name) }
}

extension Item {
    var favorite: Favorite { .item(id) }
}
