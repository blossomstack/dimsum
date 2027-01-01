import Foundation
import Network
import Observation

/// Finds Dimsum servers announcing themselves on the local network (Bonjour).
@MainActor
@Observable
final class Discovery {
    struct Server: Identifiable, Hashable {
        let name: String
        let url: URL
        var id: URL { url }
    }

    private(set) var servers: [Server] = []
    private(set) var searching = false
    @ObservationIgnored private var browser: NWBrowser?
    @ObservationIgnored private var timer: Task<Void, Never>?

    func start() {
        guard browser == nil else { return }
        searching = true
        let browser = NWBrowser(for: .bonjourWithTXTRecord(type: "_dimsum._tcp", domain: nil), using: .tcp)
        browser.browseResultsChangedHandler = { [weak self] results, _ in
            for r in results {
                guard case .service(let name, _, _, _) = r.endpoint else { continue }
                // A server behind a proxy (wisp) says where it is; the port it announces
                // from doesn't route by itself.
                if case .bonjour(let txt) = r.metadata, let url = Self.announcedURL(txt["url"]) {
                    Task { @MainActor [weak self] in self?.add(Server(name: name, url: url)) }
                    continue
                }
                Task { @MainActor [weak self] in
                    guard let url = try? await Self.resolve(r.endpoint) else { return }
                    self?.add(Server(name: name, url: url))
                }
            }
        }
        browser.start(queue: .main)
        self.browser = browser
        // Servers answer within a second or two; after that, say none were found.
        timer = Task { [weak self] in
            try? await Task.sleep(for: .seconds(8))
            self?.searching = false
        }
    }

    func stop() {
        browser?.cancel()
        browser = nil
        timer?.cancel()
        timer = nil
        searching = false
    }

    private func add(_ server: Server) {
        if !servers.contains(where: { $0.url == server.url }) {
            servers.append(server)
            servers.sort { $0.name < $1.name }
        }
    }

    /// A TXT `url` entry, if it's an http(s) address with a host.
    nonisolated static func announcedURL(_ text: String?) -> URL? {
        guard let text, var parts = URLComponents(string: text.trimmingCharacters(in: .whitespaces)),
              let scheme = parts.scheme?.lowercased(), scheme == "http" || scheme == "https",
              parts.host?.isEmpty == false else { return nil }
        parts.path = ""
        parts.query = nil
        parts.fragment = nil
        return parts.url
    }

    /// The server's IPv4 address and port, by connecting to it once.
    static func resolve(_ endpoint: NWEndpoint) async throws -> URL {
        let params = NWParameters.tcp
        (params.defaultProtocolStack.internetProtocol as? NWProtocolIP.Options)?.version = .v4
        let connection = NWConnection(to: endpoint, using: params)
        defer { connection.cancel() }
        return try await withCheckedThrowingContinuation { cont in
            let once = Once(cont)
            connection.stateUpdateHandler = { state in
                switch state {
                case .ready:
                    if case .hostPort(let host, let port) = connection.currentPath?.remoteEndpoint {
                        var address = "\(host)"
                        if let percent = address.firstIndex(of: "%") { address = String(address[..<percent]) }
                        if address.contains(":") { address = "[\(address)]" }
                        if let url = URL(string: "http://\(address):\(port.rawValue)") { return once.finish(.success(url)) }
                    }
                    once.finish(.failure(URLError(.cannotFindHost)))
                case .failed(let error), .waiting(let error):
                    once.finish(.failure(error))
                default:
                    break
                }
            }
            connection.start(queue: .main)
            DispatchQueue.main.asyncAfter(deadline: .now() + 10) { once.finish(.failure(URLError(.timedOut))) }
        }
    }
}

/// Resumes a continuation exactly once; every callback here runs on the main queue.
private final class Once: @unchecked Sendable {
    private var cont: CheckedContinuation<URL, Error>?

    init(_ cont: CheckedContinuation<URL, Error>) {
        self.cont = cont
    }

    func finish(_ result: Result<URL, Error>) {
        cont?.resume(with: result)
        cont = nil
    }
}
