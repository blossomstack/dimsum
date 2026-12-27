import SwiftUI

struct ConnectView: View {
    @Environment(AppModel.self) private var model
    @State private var discovery = Discovery()
    @State private var address = ""
    @State private var checking: String?
    @State private var error: String?
    @FocusState private var addressFocused: Bool

    var body: some View {
        ScrollView {
            VStack(spacing: Self.sectionGap) {
                VStack(spacing: Self.heroGap) {
                    Image("Logo")
                        .resizable()
                        .scaledToFit()
                        .frame(width: Self.logo, height: Self.logo)
                        .clipShape(.rect(cornerRadius: Self.logo * 0.22, style: .continuous))
                        .overlay(
                            RoundedRectangle(cornerRadius: Self.logo * 0.22, style: .continuous)
                                .strokeBorder(DS.Color.hairline, lineWidth: 1)
                        )
                        .shadow(color: .black.opacity(0.45), radius: 24, y: 12)
                        .accessibilityHidden(true)

                    Text("Connect to your Dimsum server")
                        .font(Self.titleFont)
                        .foregroundStyle(DS.Color.primary)
                        .multilineTextAlignment(.center)

                    Text("Choose a server on your network or enter its address.")
                        .font(DS.Font.meta)
                        .foregroundStyle(DS.Color.secondary)
                        .multilineTextAlignment(.center)
                }
                .padding(.top, Self.topPadding)

                VStack(alignment: .leading, spacing: 10) {
                    HStack(spacing: 10) {
                        Text("ON THIS NETWORK")
                            .font(DS.Font.eyebrow)
                            .kerning(1)
                            .foregroundStyle(DS.Color.tertiary)
                        Spacer()
                        if discovery.searching {
                            ProgressView()
                                .controlSize(.small)
                                .tint(DS.Color.secondary)
                        }
                    }
                    .padding(.horizontal, Self.cardInset)

                    VStack(alignment: .leading, spacing: 4) {
                        if discovery.servers.isEmpty {
                            HStack(spacing: 12) {
                                Image(systemName: discovery.searching ? "dot.radiowaves.left.and.right" : "wifi.slash")
                                    .foregroundStyle(DS.Color.tertiary)
                                    .accessibilityHidden(true)
                                Text(discovery.searching
                                     ? "Looking for servers…"
                                     : "None found. Is this device on the same network as the server?")
                                    .font(DS.Font.meta)
                                    .foregroundStyle(DS.Color.secondary)
                            }
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .padding(.horizontal, Self.cardInset)
                            .padding(.vertical, Self.emptyPadV)
                        } else {
                            ForEach(discovery.servers) { server in
                                Button { Task { await connect(server) } } label: {
                                    HStack(spacing: 16) {
                                        Image(systemName: "server.rack")
                                            .frame(width: Self.iconWidth)
                                            .opacity(0.75)
                                            .accessibilityHidden(true)
                                        VStack(alignment: .leading, spacing: 2) {
                                            Text(server.name)
                                                .font(DS.Font.cardTitle)
                                                .lineLimit(1)
                                            Text(server.url.host() ?? server.url.absoluteString)
                                                .font(DS.Font.cardSubtitle)
                                                .opacity(0.6)
                                                .lineLimit(1)
                                        }
                                        Spacer()
                                        if checking == server.url.absoluteString {
                                            ProgressView()
                                        } else {
                                            Image(systemName: "chevron.right")
                                                .opacity(0.45)
                                                .accessibilityHidden(true)
                                        }
                                    }
                                    .frame(maxWidth: .infinity, alignment: .leading)
                                }
                                .buttonStyle(RowButtonStyle())
                                .disabled(checking != nil)
                            }
                        }
                    }
                    .padding(.vertical, 6)
                    .background(DS.Color.raised, in: RoundedRectangle(cornerRadius: DS.radius + 4, style: .continuous))
                    .overlay(
                        RoundedRectangle(cornerRadius: DS.radius + 4, style: .continuous)
                            .strokeBorder(DS.Color.hairline, lineWidth: 1)
                    )
                    .tvFocusSection()
                }

                VStack(alignment: .leading, spacing: 10) {
                    Text("OR TYPE ITS ADDRESS")
                        .font(DS.Font.eyebrow)
                        .kerning(1)
                        .foregroundStyle(DS.Color.tertiary)
                        .padding(.horizontal, Self.cardInset)

                    VStack(spacing: Self.inputGap) {
                        TextField("e.g. 192.168.1.20:8096", text: $address)
                            .textContentType(.URL)
                            .autocorrectionDisabled()
                            .focused($addressFocused)
                            #if os(iOS)
                            .textInputAutocapitalization(.never)
                            .keyboardType(.URL)
                            .font(DS.Font.body)
                            .foregroundStyle(DS.Color.primary)
                            .padding(.horizontal, 16)
                            .padding(.vertical, 14)
                            .background(
                                RoundedRectangle(cornerRadius: DS.radius, style: .continuous)
                                    .fill(Color.white.opacity(0.06))
                            )
                            .overlay(
                                RoundedRectangle(cornerRadius: DS.radius, style: .continuous)
                                    .strokeBorder(addressFocused ? Color.white.opacity(0.45) : DS.Color.hairline, lineWidth: 1)
                            )
                            #endif
                            .onSubmit { Task { await connect(address) } }

                        Button {
                            Task { await connect(address) }
                        } label: {
                            Group {
                                if checking == address {
                                    ProgressView()
                                } else {
                                    Text("Connect")
                                }
                            }
                            .frame(maxWidth: .infinity)
                        }
                        .dsButton(.primary)
                        .disabled(address.trimmingCharacters(in: .whitespaces).isEmpty || checking != nil)
                    }
                    .padding(Self.cardInset)
                    .background(DS.Color.raised, in: RoundedRectangle(cornerRadius: DS.radius + 4, style: .continuous))
                    .overlay(
                        RoundedRectangle(cornerRadius: DS.radius + 4, style: .continuous)
                            .strokeBorder(DS.Color.hairline, lineWidth: 1)
                    )
                    .tvFocusSection()
                }

                if let error {
                    OnboardingErrorBanner(message: error)
                }
            }
            .padding(.horizontal, DS.margin)
            .padding(.bottom, DS.shelfGap)
            .frame(maxWidth: Self.width)
            .frame(maxWidth: .infinity)
        }
        .onboardingBackdrop()
        .onAppear { discovery.start() }
        .onDisappear { discovery.stop() }
        .onChange(of: address) { _, _ in
            if error != nil { error = nil }
        }
    }

    #if os(tvOS)
    private static let width: CGFloat = 860
    private static let logo: CGFloat = 104
    private static let topPadding: CGFloat = 56
    private static let sectionGap: CGFloat = 40
    private static let heroGap: CGFloat = 18
    private static let cardInset: CGFloat = 24
    private static let emptyPadV: CGFloat = 20
    private static let inputGap: CGFloat = 24
    private static let iconWidth: CGFloat = 36
    private static let titleFont = DS.Font.display
    #else
    private static let width: CGFloat = 480
    private static let logo: CGFloat = 72
    private static let topPadding: CGFloat = 44
    private static let sectionGap: CGFloat = 24
    private static let heroGap: CGFloat = 12
    private static let cardInset: CGFloat = 14
    private static let emptyPadV: CGFloat = 12
    private static let inputGap: CGFloat = 14
    private static let iconWidth: CGFloat = 24
    private static let titleFont = DS.Font.pageTitle
    #endif

    private func connect(_ server: Discovery.Server) async {
        checking = server.url.absoluteString
        defer { checking = nil }
        await check(server.url)
    }

    private func connect(_ text: String) async {
        let trimmed = text.trimmingCharacters(in: .whitespaces)
        guard !trimmed.isEmpty else { return }
        guard let url = AppModel.serverURL(from: trimmed) else {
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
