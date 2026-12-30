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
    @State private var loaded = false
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
            } else if loaded {
                tabs(model.libraries)
            } else if let error {
                VStack(spacing: 24) {
                    Image(systemName: "wifi.exclamationmark")
                        .font(.system(size: 44, weight: .semibold))
                        .foregroundStyle(DS.Color.secondary)
                        .accessibilityHidden(true)
                    Text(error)
                        .font(DS.Font.meta)
                        .foregroundStyle(DS.Color.secondary)
                        .multilineTextAlignment(.center)
                        .frame(maxWidth: 520)
                    HStack(spacing: 16) {
                        Button("Try again") { Task { await load() } }
                            .dsButton(.primary)
                        Button("Change server") { model.server = nil }
                            .dsButton(.secondary)
                    }
                }
                .padding(DS.margin)
                .frame(maxWidth: .infinity, maxHeight: .infinity)
                .onboardingBackdrop()
            } else {
                ProgressView()
                    .tint(DS.Color.secondary)
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
                    .canvas()
            }
        }
        .task(id: Session(server: model.server, token: model.token)) { await load() }
    }

    @ViewBuilder private func tabs(_ libraries: [Library]) -> some View {
        #if os(tvOS)
        TVRootTabs(libraries: libraries)
        #else
        let video = libraries.filter { $0.videos > 0 }
        let music = libraries.filter { $0.tracks > 0 }
        @Bindable var bindable = model
        TabView(selection: $bindable.selectedIOSTab) {
            if !video.isEmpty {
                HomeView()
                    .tabItem { Label("Home", systemImage: "house") }
                    .tag(IOSTab.home)
                BrowseView()
                    .tabItem { Label("Movies & Shows", systemImage: "film.stack") }
                    .tag(IOSTab.browse)
            }
            if model.hasLiveTV {
                LiveTVView()
                    .tabItem { Label("Live TV", systemImage: "tv") }
                    .tag(IOSTab.liveTV)
            }
            if !music.isEmpty {
                MusicView()
                    .tabItem { Label("Music", systemImage: "music.note") }
                    .tag(IOSTab.music)
            }
            SearchView()
                .tabItem { Label("Search", systemImage: "magnifyingglass") }
                .tag(IOSTab.search)
        }
        .sheet(isPresented: Binding(get: { model.showProfile }, set: { model.showProfile = $0 })) {
            ProfileView()
                .preferredColorScheme(.dark)
        }
        .safeAreaInset(edge: .bottom) {
            // Hidden while typing, or when paused on video/Live TV tabs.
            if !typing && model.showMiniPlayer {
                NowPlayingCard()
                    .padding(.horizontal)
                    .padding(.bottom, 56)
                    .transition(.move(edge: .bottom).combined(with: .opacity))
            }
        }
        .animation(.easeInOut(duration: 0.2), value: model.showMiniPlayer)
        .onReceive(NotificationCenter.default.publisher(for: UIResponder.keyboardWillShowNotification)) { _ in typing = true }
        .onReceive(NotificationCenter.default.publisher(for: UIResponder.keyboardWillHideNotification)) { _ in typing = false }
        #endif
    }

    private func load() async {
        guard let api = model.api else { return }
        loaded = false
        error = nil
        needsSetup = false
        do {
            let info = try await api.serverInfo()
            needsSetup = info.setup
            guard !info.setup, model.token != nil else { return }
            model.viewer = try await api.me()
            let found = try await api.libraries()
            model.libraries = found
            #if os(iOS)
            if !found.contains(where: { $0.videos > 0 }) && (model.selectedIOSTab == .home || model.selectedIOSTab == .browse) {
                model.selectedIOSTab = found.contains(where: { $0.tracks > 0 }) ? .music : .search
            }
            #endif
            loaded = true
            await model.loadFavorites()
            await model.loadIPTV(includeSources: model.viewer?.owner == true)
        }
        catch let failure as API.Failure where failure.code == 401 {
            // The sign-in expired; the picker takes over once the token is dropped.
        }
        catch { self.error = "Couldn't reach \(api.base.absoluteString).\n\(error.localizedDescription)" }
    }
}

/// The profile tab (tvOS) or sheet (iOS): who is watching, switching viewer, and the settings.
struct ProfileView: View {
    @Environment(AppModel.self) private var model
    #if os(iOS)
    @Environment(\.dismiss) private var dismiss
    #endif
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
                        if model.viewer?.owner == true {
                            group("Library") {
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
                            group("Live TV") {
                                NavigationLink { IPTVSourcesView() } label: { item("IPTV Sources", "tv", chevron: true) }
                                    .buttonStyle(RowButtonStyle())
                            }
                        }
                        group("Server") {
                            HStack {
                                item("Address", "server.rack")
                                Text(model.server?.absoluteString ?? "")
                                    .font(DS.Font.cardSubtitle)
                                    .foregroundStyle(DS.Color.secondary)
                                    .lineLimit(1)
                                    .truncationMode(.middle)
                            }
                            .padding(.horizontal, rowInset)
                            .padding(.vertical, rowInset * 0.55)
                            Button(role: .destructive) {
                                model.audio.stop()
                                model.server = nil
                            } label: { item("Change server", "rectangle.portrait.and.arrow.right") }
                                .buttonStyle(RowButtonStyle())
                        }
                        #if os(tvOS)
                        group("Playback diagnostics") {
                            diagnosticToggle("Stream via HLS", "dot.radiowaves.left.and.right", \.streamViaHLS)
                            diagnosticToggle("Match frame rate", "tv", \.matchFrameRate)
                            diagnosticToggle("Audio tap", "waveform", \.audioTap)
                            diagnosticToggle("Default audio route policy", "airplay.audio", \.defaultRoutePolicy)
                        }
                        #endif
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
            .miniPlayerClearance()
            .pageTitle(model.viewer?.name ?? "Profile")
            #if os(iOS)
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .confirmationAction) {
                    Button("Done") { dismiss() }
                        .foregroundStyle(DS.Color.primary)
                }
            }
            #endif
        }
    }

    @ViewBuilder private func group(_ title: String, @ViewBuilder _ rows: () -> some View) -> some View {
        Text(title.uppercased()).font(DS.Font.eyebrow).kerning(1).foregroundStyle(DS.Color.tertiary)
            .padding(.leading, rowInset).padding(.top, DS.headerGap)
        VStack(alignment: .leading, spacing: 4) { rows() }
            .padding(.vertical, 6)
            .background(DS.Color.raised, in: RoundedRectangle(cornerRadius: DS.radius + 4, style: .continuous))
            .overlay(
                RoundedRectangle(cornerRadius: DS.radius + 4, style: .continuous)
                    .strokeBorder(DS.Color.hairline, lineWidth: 1)
            )
            .tvFocusSection()
    }

    #if os(tvOS)
    private func diagnosticToggle(_ title: String, _ symbol: String, _ key: ReferenceWritableKeyPath<AppModel, Bool>) -> some View {
        Toggle(isOn: Binding(get: { model[keyPath: key] }, set: { model[keyPath: key] = $0 })) { item(title, symbol) }
            .padding(.horizontal, rowInset)
            .padding(.vertical, rowInset * 0.3)
    }
    #endif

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

#if os(iOS)
/// Compact circular viewer avatar button on iOS (Apple TV app style), opening ProfileView.
struct ProfileAvatarButton: View {
    @Environment(AppModel.self) private var model
    var size: CGFloat = 30

    var body: some View {
        Button {
            model.showProfile = true
        } label: {
            if let viewer = model.viewer {
                ViewerBadge(viewer: viewer, size: size, named: false)
            } else {
                Image(systemName: "person.crop.circle.fill")
                    .font(.system(size: size))
                    .foregroundStyle(DS.Color.secondary)
            }
        }
        .buttonStyle(.plain)
        .accessibilityLabel(model.viewer?.name ?? "Profile")
        .accessibilityIdentifier("profile-button")
    }
}

extension View {
    /// Adds the viewer's circular profile avatar to the top-right toolbar on iOS root tabs.
    func profileToolbarButton() -> some View {
        toolbar {
            ToolbarItem(placement: .topBarTrailing) {
                ProfileAvatarButton(size: 30)
            }
        }
    }
}
#else
extension View {
    func profileToolbarButton() -> some View { self }
}
#endif

#if os(tvOS)
private enum TVTab: Hashable {
    case home, browse, liveTV, music, search, profile
}

/// Pinned top navigation bar on tvOS: stays fixed while tab content scrolls below it.
private struct TVRootTabs: View {
    @Environment(AppModel.self) private var model
    let libraries: [Library]
    @State private var selected: TVTab = .home
    @FocusState private var focusedTab: TVTab?

    private var hasVideo: Bool { libraries.contains { $0.videos > 0 } }
    private var hasMusic: Bool { libraries.contains { $0.tracks > 0 } }

    private var items: [(tab: TVTab, title: String)] {
        var result: [(TVTab, String)] = []
        if hasVideo {
            result.append((.home, "Home"))
            result.append((.browse, "Movies & Shows"))
        }
        if model.hasLiveTV {
            result.append((.liveTV, "Live TV"))
        }
        if hasMusic {
            result.append((.music, "Music"))
        }
        result.append((.search, "Search"))
        result.append((.profile, model.viewer?.name ?? "Profile"))
        return result
    }

    private var active: TVTab {
        if items.contains(where: { $0.tab == selected }) { return selected }
        return items.first?.tab ?? .profile
    }

    var body: some View {
        let hideNav = model.tvNavHiddenCount > 0
        ZStack(alignment: .top) {
            tabContent
                .padding(.top, !hideNav && active != .home ? 64 : 0)
                .onExitCommand(perform: !hideNav && focusedTab == nil ? { focusedTab = active } : nil)
            if !hideNav {
                navBar(floating: active == .home)
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(DS.Color.canvas.ignoresSafeArea())
        // Play/Pause on the remote reaches the focused view, not the system's remote
        // commands, so music needs a handler wherever focus is. A video's player has its own.
        .onPlayPauseCommand(perform: model.audio.current != nil && !model.watching ? { model.audio.toggle() } : nil)
        .onChange(of: focusedTab) { old, new in
            if old != nil && new == nil && active == .home && !hideNav {
                model.homeFocusTrigger += 1
            }
        }
    }

    @ViewBuilder private var tabContent: some View {
        Group {
            switch active {
            case .home: HomeView()
            case .browse: BrowseView()
            case .liveTV: LiveTVView()
            case .music: MusicView()
            case .search: SearchView()
            case .profile: ProfileView()
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }

    private func navBar(floating: Bool) -> some View {
        HStack(spacing: 12) {
            ForEach(items, id: \.tab) { item in
                Button {
                    selected = item.tab
                } label: {
                    Text(item.title)
                }
                .buttonStyle(PillButtonStyle(selected: active == item.tab))
                .focused($focusedTab, equals: item.tab)
            }
        }
        .padding(.horizontal, 18)
        .padding(.vertical, 10)
        .background(.ultraThinMaterial, in: Capsule())
        .environment(\.colorScheme, .dark)
        .shadow(color: .black.opacity(0.35), radius: 20, y: 8)
        .padding(.top, 36)
        .padding(.bottom, 12)
        .frame(maxWidth: .infinity)
        .background {
            if floating {
                LinearGradient(colors: [DS.Color.canvas.opacity(0.75), .clear], startPoint: .top, endPoint: .bottom)
                    .allowsHitTesting(false)
            } else {
                DS.Color.canvas
            }
        }
        .ignoresSafeArea(edges: .top)
        .focusSection()
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("tv-nav-bar")
    }
}
#endif
