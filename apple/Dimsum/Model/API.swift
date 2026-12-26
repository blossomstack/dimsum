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
}

struct PlayInfo: Decodable {
    let mode: String
    let url: String
}

/// Talks to one Dimsum server.
struct API {
    let base: URL

    enum Failure: LocalizedError {
        case status(Int)
        var errorDescription: String? {
            switch self {
            case .status(let code): "The server answered \(code)."
            }
        }
    }

    func url(_ path: String) -> URL {
        URL(string: path, relativeTo: base)!.absoluteURL
    }

    private func get<T: Decodable>(_ path: String) async throws -> T {
        var request = URLRequest(url: url(path))
        request.timeoutInterval = 20
        let (data, response) = try await URLSession.shared.data(for: request)
        if let http = response as? HTTPURLResponse, !(200..<300).contains(http.statusCode) {
            throw Failure.status(http.statusCode)
        }
        return try JSONDecoder().decode(T.self, from: data)
    }

    func libraries() async throws -> [Library] {
        try await get("/api/libraries")
    }

    func items(in library: Library) async throws -> [Item] {
        let name = library.name.addingPercentEncoding(withAllowedCharacters: .urlPathAllowed) ?? library.name
        return try await get("/api/libraries/\(name)/items")
    }

    func play(_ item: Item) async throws -> URL {
        let info: PlayInfo = try await get("/api/items/\(item.id)/play")
        return url(info.url)
    }

    func image(_ item: Item) -> URL {
        url("/api/items/\(item.id)/image")
    }
}

extension Item {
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

    var durationText: String {
        let total = Int(duration.rounded())
        let (h, m, s) = (total / 3600, total / 60 % 60, total % 60)
        return h > 0 ? String(format: "%d:%02d:%02d", h, m, s) : String(format: "%d:%02d", m, s)
    }
}
