import SwiftUI

struct ConnectView: View {
    @Environment(AppModel.self) private var model
    @State private var discovery = Discovery()
    @State private var address = ""
    @State private var checking: String?
    @State private var error: String?

    var body: some View {
        ScrollView {
            VStack(spacing: 24) {
                Image("Logo").resizable().frame(width: 96, height: 96).clipShape(.rect(cornerRadius: 22))
                    .padding(.top, 60)
                Text("Connect to your Dimsum server").font(.title2.bold()).multilineTextAlignment(.center)

                VStack(alignment: .leading, spacing: 8) {
                    HStack {
                        Text("On this network").font(.headline)
                        Spacer()
                        if discovery.searching { ProgressView() }
                    }
                    if discovery.servers.isEmpty {
                        Text(discovery.searching ? "Looking for servers…" : "None found. Is this device on the same network as the server?")
                            .foregroundStyle(.secondary)
                    }
                    ForEach(discovery.servers) { server in
                        Button { Task { await connect(server) } } label: {
                            HStack {
                                Image(systemName: "server.rack")
                                Text(server.name)
                                Spacer()
                                if checking == server.url.absoluteString { ProgressView() } else { Image(systemName: "chevron.right").foregroundStyle(.tertiary) }
                            }
                            #if !os(tvOS)
                            .padding()
                            .background(.quaternary.opacity(0.5), in: RoundedRectangle(cornerRadius: 12))
                            #endif
                        }
                        #if !os(tvOS)
                        // tvOS keeps its own button, which shows which row has focus.
                        .buttonStyle(.plain)
                        #endif
                    }
                }

                VStack(alignment: .leading, spacing: 8) {
                    Text("Or type its address").font(.headline)
                    TextField("e.g. 192.168.1.20:8096", text: $address)
                        .textContentType(.URL)
                        .autocorrectionDisabled()
                        #if os(iOS)
                        .textInputAutocapitalization(.never)
                        .keyboardType(.URL)
                        .textFieldStyle(.roundedBorder)
                        #endif
                        .onSubmit { Task { await connect(address) } }
                    Button {
                        Task { await connect(address) }
                    } label: {
                        Group { if checking == address { ProgressView() } else { Text("Connect") } }.frame(maxWidth: .infinity)
                    }
                    .buttonStyle(.borderedProminent)
                    .disabled(address.isEmpty || checking != nil)
                }

                if let error { Text(error).foregroundStyle(.red).multilineTextAlignment(.center) }
            }
            .padding()
            .frame(maxWidth: Self.width)
            .frame(maxWidth: .infinity)
        }
        .onAppear { discovery.start() }
        .onDisappear { discovery.stop() }
    }

    #if os(tvOS)
    private static let width: CGFloat = 800
    #else
    private static let width: CGFloat = 520
    #endif

    private func connect(_ server: Discovery.Server) async {
        checking = server.url.absoluteString
        defer { checking = nil }
        await check(server.url)
    }

    private func connect(_ text: String) async {
        guard let url = AppModel.serverURL(from: text) else {
            error = "That doesn't look like an address."
            return
        }
        checking = text
        defer { checking = nil }
        await check(url)
    }

    private func check(_ url: URL) async {
        error = nil
        do {
            _ = try await API(base: url).serverInfo()
            model.server = url
        } catch {
            self.error = "Couldn't reach \(url.absoluteString): \(error.localizedDescription)"
        }
    }
}
