import Foundation

/// A show put together from its episodes, wherever its folder is.
struct Show: Hashable, Identifiable {
    let ref: ShowRef
    /// In season and episode order.
    let episodes: [Item]
    var id: ShowRef { ref }
    var name: String { ref.name }

    var seasons: [Int?] { Array(Set(episodes.map(\.season))).sorted { ($0 ?? 0) < ($1 ?? 0) } }
    var unwatched: Int { episodes.filter { !$0.watched }.count }
    var newest: Int { episodes.map(\.id).max() ?? 0 }

    /// The episode stopped part-way, else the first unwatched one after the last watched.
    var upNext: Item? {
        if let started = episodes.first(where: { $0.position > 0 }) { return started }
        let lastWatched = episodes.lastIndex(where: \.watched) ?? -1
        return episodes[(lastWatched + 1)...].first { !$0.watched } ?? episodes.first { !$0.watched }
    }

    func after(_ ep: Item) -> [Item] {
        guard let i = episodes.firstIndex(where: { $0.id == ep.id }) else { return [] }
        return Array(episodes[(i + 1)...])
    }

    /// "2 Seasons", "4 Episodes".
    var summary: String {
        let s = seasons.compactMap { $0 }.count
        return s > 1 ? "\(s) Seasons" : "\(episodes.count) Episode\(episodes.count == 1 ? "" : "s")"
    }
}

/// Every film and show the viewer can see, across their folders: browsing is by kind, not folder.
struct VideoCatalog {
    /// Films and other single videos (home videos too), by title.
    let films: [Item]
    let shows: [Show]
    /// Newest first: the server numbers items as it finds them.
    let recentlyAdded: [Entry]

    enum Entry: Identifiable, Hashable {
        case film(Item), show(Show)
        var id: String {
            switch self {
            case .film(let i): "film:\(i.id)"
            case .show(let s): "show:\(s.ref.library)/\(s.name)"
            }
        }
        var favorite: Favorite {
            switch self {
            case .film(let i): i.favorite
            case .show(let s): s.ref.favorite
            }
        }
        var newest: Int {
            switch self {
            case .film(let i): i.id
            case .show(let s): s.newest
            }
        }
    }

    init(items: [Item]) {
        let videos = items.filter(\.isVideo)
        films = videos.filter { $0.kind != "episode" }
            .sorted { $0.title.localizedStandardCompare($1.title) == .orderedAscending }
        shows = Dictionary(grouping: videos.filter { $0.kind == "episode" }) { ShowRef(library: $0.library, name: $0.show ?? "Unknown show") }
            .map { ref, eps in
                Show(ref: ref, episodes: eps.sorted { ($0.season ?? 0, $0.episode ?? 0, $0.title) < ($1.season ?? 0, $1.episode ?? 0, $1.title) })
            }
            .sorted { $0.name.localizedStandardCompare($1.name) == .orderedAscending }
        recentlyAdded = (films.map(Entry.film) + shows.map(Entry.show)).sorted { $0.newest > $1.newest }
    }

    func show(_ ref: ShowRef) -> Show? { shows.first { $0.ref == ref } }

    var isEmpty: Bool { films.isEmpty && shows.isEmpty }
}
