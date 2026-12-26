import Foundation
import Observation

@Observable
final class AppModel {
    private static let serverKey = "server"

    var server: URL? {
        didSet { UserDefaults.standard.set(server?.absoluteString, forKey: Self.serverKey) }
    }
    var api: API? { server.map(API.init) }
    let audio = AudioPlayer()

    init() {
        server = UserDefaults.standard.string(forKey: Self.serverKey).flatMap(URL.init(string:))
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
