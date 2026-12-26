import Foundation
import Network
import Observation

/// Finds Dimsum servers on the local network two ways: their Bonjour announcement,
/// and by asking every address on this Wi-Fi network, for routers that drop the announcement.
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
    @ObservationIgnored private var scan: Task<Void, Never>?

    static let ports = [8096, 8097]

    func start() {
        guard browser == nil else { return }
        searching = true
        let browser = NWBrowser(for: .bonjour(type: "_dimsum._tcp", domain: nil), using: .tcp)
        browser.browseResultsChangedHandler = { [weak self] results, _ in
            for r in results {
                guard case .service(let name, _, _, _) = r.endpoint else { continue }
                Task { @MainActor [weak self] in
                    guard let url = try? await Self.resolve(r.endpoint) else { return }
                    self?.add(Server(name: name, url: url))
                }
            }
        }
        browser.start(queue: .main)
        self.browser = browser
        scan = Task { [weak self] in
            await self?.scanNetwork()
            self?.searching = false
        }
    }

    func stop() {
        browser?.cancel()
        browser = nil
        scan?.cancel()
        scan = nil
        searching = false
    }

    private func add(_ server: Server) {
        if let i = servers.firstIndex(where: { $0.url == server.url }) {
            // A Bonjour name beats "Dimsum at <address>".
            if servers[i].name.contains(" at ") { servers[i] = server }
        } else {
            servers.append(server)
            servers.sort { $0.name < $1.name }
        }
    }

    private func scanNetwork() async {
        let hosts = LocalNetwork.hosts()
        let session = URLSession(configuration: {
            let c = URLSessionConfiguration.ephemeral
            c.timeoutIntervalForRequest = 2
            c.waitsForConnectivity = false
            return c
        }())
        let candidates = hosts.flatMap { host in Self.ports.map { (host, $0) } }
        await withTaskGroup(of: Server?.self) { group in
            var next = candidates.makeIterator()
            func enqueue() {
                guard let (host, port) = next.next() else { return }
                group.addTask { await Self.probe(host: host, port: port, session: session) }
            }
            for _ in 0..<64 { enqueue() }
            while let found = await group.next() {
                if Task.isCancelled { group.cancelAll(); return }
                if let found { add(found) }
                enqueue()
            }
        }
    }

    private struct Info: Decodable { let name: String }

    nonisolated private static func probe(host: String, port: Int, session: URLSession) async -> Server? {
        guard let url = URL(string: "http://\(host):\(port)"),
              let (data, response) = try? await session.data(from: url.appendingPathComponent("api/server")),
              (response as? HTTPURLResponse)?.statusCode == 200,
              let info = try? JSONDecoder().decode(Info.self, from: data),
              info.name == "dimsum"
        else { return nil }
        return Server(name: "Dimsum at \(host)", url: url)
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

/// This device's Wi-Fi (or wired) IPv4 networks.
enum LocalNetwork {
    /// Every other address on them, nearest first; at most 1022 per network.
    static func hosts() -> [String] {
        var out: [String] = []
        var ifaddr: UnsafeMutablePointer<ifaddrs>?
        guard getifaddrs(&ifaddr) == 0, let first = ifaddr else { return [] }
        defer { freeifaddrs(ifaddr) }
        for ptr in sequence(first: first, next: { $0.pointee.ifa_next }) {
            let ifa = ptr.pointee
            let name = String(cString: ifa.ifa_name)
            guard name.hasPrefix("en"), let addr = ifa.ifa_addr, addr.pointee.sa_family == UInt8(AF_INET),
                  let mask = ifa.ifa_netmask else { continue }
            let ip = addr.withMemoryRebound(to: sockaddr_in.self, capacity: 1) { UInt32(bigEndian: $0.pointee.sin_addr.s_addr) }
            var m = mask.withMemoryRebound(to: sockaddr_in.self, capacity: 1) { UInt32(bigEndian: $0.pointee.sin_addr.s_addr) }
            if m < 0xFFFF_FC00 { m = 0xFFFF_FC00 }
            let network = ip & m
            let broadcast = network | ~m
            guard broadcast > network + 1 else { continue }
            let all = ((network + 1)..<broadcast).filter { $0 != ip }
            out += all.sorted { a, b in
                // Same /24 first, then by distance from this device.
                let sa = (a >> 8) == (ip >> 8), sb = (b >> 8) == (ip >> 8)
                if sa != sb { return sa }
                return a.distance(to: ip).magnitude < b.distance(to: ip).magnitude
            }.map { "\($0 >> 24).\($0 >> 16 & 0xFF).\($0 >> 8 & 0xFF).\($0 & 0xFF)" }
        }
        return out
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
