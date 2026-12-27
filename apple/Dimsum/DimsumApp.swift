import SwiftUI

@main
struct DimsumApp: App {
    @State private var model = AppModel()

    var body: some Scene {
        WindowGroup {
            RootView().environment(model)
                .preferredColorScheme(.dark)
        }
    }
}

struct RootView: View {
    @Environment(AppModel.self) private var model
    @State private var typing = false
    @State private var libraries: [Library]?
    @State private var needsSetup = false
    @State private var error: String?

    private struct Session: Equatable {
        let server: URL?
        let token: String?
    }

    var body: some View {
        Group {
            if model.server == nil {
                ConnectView()
            } else if needsSetup {
                OwnerSetupView()
            } else if model.token == nil && error == nil {
                ViewerPickerView()
            } else if let libraries {
                tabs(libraries)
            } else if let error {
                VStack(spacing: 20) {
                    Text(error).multilineTextAlignment(.center)
                    Button("Try again") { Task { await load() } }
                    Button("Change server") { model.server = nil }
                }
                .padding()
            } else {
                ProgressView()
            }
        }
        .task(id: Session(server: model.server, token: model.token)) { await load() }
    }

    private func tabs(_ libraries: [Library]) -> some View {
        let video = libraries.filter { $0.videos > 0 }
        let music = libraries.filter { $0.tracks > 0 }
        return TabView {
            if !video.isEmpty {
                HomeView().tabItem { Label("Home", systemImage: "house") }
                BrowseView().tabItem { Label("Movies & Shows", systemImage: "film.stack") }
            }
            if !music.isEmpty {
                MusicView().tabItem { Label("Music", systemImage: "music.note") }
            }
            SearchView().tabItem { Label("Search", systemImage: "magnifyingglass") }
            // Settings live behind the profile, as in Apple's apps.
            ProfileView().tabItem { Label(model.viewer?.name ?? "Profile", systemImage: "person.crop.circle") }
        }
        #if os(tvOS)
        // Play/Pause on the remote reaches the focused view, not the system's remote
        // commands, so music needs a handler wherever focus is. A video's player has its own.
        .onPlayPauseCommand(perform: model.audio.current != nil && !model.watching ? { model.audio.toggle() } : nil)
        #else
        .safeAreaInset(edge: .bottom) {
            // Hidden while typing, when the tab bar it sits on is under the keyboard.
            if !typing { NowPlayingCard().padding(.horizontal).padding(.bottom, 56) }
        }
        .onReceive(NotificationCenter.default.publisher(for: UIResponder.keyboardWillShowNotification)) { _ in typing = true }
        .onReceive(NotificationCenter.default.publisher(for: UIResponder.keyboardWillHideNotification)) { _ in typing = false }
        #endif
    }

    private func load() async {
        guard let api = model.api else { return }
        libraries = nil
        error = nil
        needsSetup = false
        do {
            let info = try await api.serverInfo()
            needsSetup = info.setup
            guard !info.setup, model.token != nil else { return }
            model.viewer = try await api.me()
            let found = try await api.libraries()
            model.libraries = found
            libraries = found
            await model.loadFavorites()
        }
        catch let failure as API.Failure where failure.code == 401 {
            // The sign-in expired; the picker takes over once the token is dropped.
        }
        catch { self.error = "Couldn't reach \(api.base.absoluteString).\n\(error.localizedDescription)" }
    }
}

/// The profile tab: who is watching, switching viewer, and the settings.
struct ProfileView: View {
    @Environment(AppModel.self) private var model
    @State private var scanned = false

    var body: some View {
        NavigationStack {
            ScrollView {
                VStack(spacing: DS.shelfGap * 0.6) {
                    if let viewer = model.viewer {
                        VStack(spacing: DS.headerGap) {
                            ViewerBadge(viewer: viewer, size: badge, named: false)
                            Text(viewer.name).font(DS.Font.pageTitle).foregroundStyle(.white)
                            Text(viewer.owner ? "Owner" : "Viewer").font(DS.Font.meta).foregroundStyle(DS.Color.secondary)
                            Button { model.signOut() } label: { Label("Switch Viewer", systemImage: "person.2.circle") }
                                .dsButton(.secondary)
                                .padding(.top, DS.headerGap)
                        }
                        .padding(.top, DS.headerGap * 2)
                    }
                    VStack(alignment: .leading, spacing: 6) {
                        group("Library") {
                            if model.viewer?.owner == true {
                                NavigationLink { ManageViewersView() } label: { item("Viewers", "person.2", chevron: true) }
                                    .buttonStyle(RowButtonStyle())
                                Button {
                                    guard let api = model.api else { return }
                                    scanned = true
                                    Task { try? await api.scan() }
                                } label: { item(scanned ? "Looking for new files…" : "Look for New Files", "arrow.clockwise") }
                                    .buttonStyle(RowButtonStyle())
                                    .disabled(scanned)
                            }
                        }
                        group("Server") {
                            HStack {
                                item("Address", "server.rack")
                                Text(model.server?.absoluteString ?? "").foregroundStyle(DS.Color.secondary)
                            }
                            .padding(.horizontal, rowInset)
                            Button(role: .destructive) {
                                model.audio.stop()
                                model.server = nil
                            } label: { item("Change server", "rectangle.portrait.and.arrow.right") }
                                .buttonStyle(RowButtonStyle())
                        }
                        Text("Dimsum \(Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String ?? "")")
                            .font(DS.Font.cardSubtitle).foregroundStyle(DS.Color.tertiary)
                            .padding(.leading, rowInset).padding(.top, DS.headerGap)
                    }
                    .frame(maxWidth: 1000)
                }
                .frame(maxWidth: .infinity)
                .pageMargins()
                .padding(.bottom, DS.shelfGap)
            }
            .canvas()
            .pageTitle(model.viewer?.name ?? "Profile")
            #if os(iOS)
            .navigationBarTitleDisplayMode(.inline)
            #endif
        }
    }

    @ViewBuilder private func group(_ title: String, @ViewBuilder _ rows: () -> some View) -> some View {
        Text(title.uppercased()).font(DS.Font.eyebrow).kerning(1).foregroundStyle(DS.Color.tertiary)
            .padding(.leading, rowInset).padding(.top, DS.headerGap)
        VStack(alignment: .leading, spacing: 4) { rows() }
            .padding(.vertical, 6)
            .background(DS.Color.raised, in: RoundedRectangle(cornerRadius: DS.radius + 4, style: .continuous))
            .tvFocusSection()
    }

    private func item(_ title: String, _ symbol: String, chevron: Bool = false) -> some View {
        HStack(spacing: 16) {
            Image(systemName: symbol).frame(width: symbolWidth).opacity(0.7)
            Text(title)
            Spacer()
            if chevron { Image(systemName: "chevron.right").opacity(0.4) }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    #if os(tvOS)
    private let badge: CGFloat = 160
    private let rowInset: CGFloat = 24
    private let symbolWidth: CGFloat = 40
    #else
    private let badge: CGFloat = 88
    private let rowInset: CGFloat = 12
    private let symbolWidth: CGFloat = 24
    #endif
}
