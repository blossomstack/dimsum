import Foundation
import Network
import Observation

/// Finds Dimsum servers announcing themselves on the local network.
@Observable
final class Discovery {
    struct Server: Identifiable, Hashable {
        let name: String
        let endpoint: NWEndpoint
        var id: String { name }
    }

    private(set) var servers: [Server] = []
    @ObservationIgnored private var browser: NWBrowser?

    func start() {
        guard browser == nil else { return }
        let browser = NWBrowser(for: .bonjour(type: "_dimsum._tcp", domain: nil), using: .tcp)
        browser.browseResultsChangedHandler = { [weak self] results, _ in
            let found = results.compactMap { r -> Server? in
                guard case .service(let name, _, _, _) = r.endpoint else { return nil }
                return Server(name: name, endpoint: r.endpoint)
            }
            DispatchQueue.main.async { self?.servers = found.sorted { $0.name < $1.name } }
        }
        browser.start(queue: .main)
        self.browser = browser
    }

    func stop() {
        browser?.cancel()
        browser = nil
    }

    /// The server's IPv4 address and port, by connecting to it once.
    static func resolve(_ server: Server) async throws -> URL {
        let params = NWParameters.tcp
        (params.defaultProtocolStack.internetProtocol as? NWProtocolIP.Options)?.version = .v4
        let connection = NWConnection(to: server.endpoint, using: params)
        defer { connection.cancel() }
        return try await withCheckedThrowingContinuation { cont in
            let once = Once(cont)
            let finish = once.finish
            connection.stateUpdateHandler = { state in
                switch state {
                case .ready:
                    if case .hostPort(let host, let port) = connection.currentPath?.remoteEndpoint {
                        var address = "\(host)"
                        if let percent = address.firstIndex(of: "%") { address = String(address[..<percent]) }
                        if address.contains(":") { address = "[\(address)]" }
                        if let url = URL(string: "http://\(address):\(port.rawValue)") { return finish(.success(url)) }
                    }
                    finish(.failure(URLError(.cannotFindHost)))
                case .failed(let error), .waiting(let error):
                    finish(.failure(error))
                default:
                    break
                }
            }
            connection.start(queue: .main)
            DispatchQueue.main.asyncAfter(deadline: .now() + 10) { finish(.failure(URLError(.timedOut))) }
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
