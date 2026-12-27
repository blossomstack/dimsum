import SwiftUI

@main
struct DimsumApp: App {
    @State private var model = AppModel()

    var body: some Scene {
        WindowGroup {
            RootView().environment(model)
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
                WatchView(libraries: video).tabItem { Label("Watch", systemImage: "play.tv") }
            }
            if !music.isEmpty {
                ListenView().tabItem { Label("Listen", systemImage: "music.note") }
            }
            SearchView().tabItem { Label("Search", systemImage: "magnifyingglass") }
            SettingsView().tabItem { Label("Settings", systemImage: "gear") }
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

struct SettingsView: View {
    @Environment(AppModel.self) private var model
    @State private var scanned = false

    var body: some View {
        NavigationStack {
            List {
                Section("Watching as") {
                    if let viewer = model.viewer {
                        HStack(spacing: 12) {
                            ViewerBadge(viewer: viewer, size: rowBadge, named: false)
                            Text(viewer.name)
                        }
                        if viewer.owner {
                            NavigationLink { ManageViewersView() } label: { Label("Viewers", systemImage: "person.2") }
                        }
                    }
                    Button("Switch Viewer") { model.signOut() }
                }
                Section("Server") {
                    Text(model.server?.absoluteString ?? "")
                    if model.viewer?.owner == true {
                        Button(scanned ? "Looking for new files…" : "Look for New Files") {
                            guard let api = model.api else { return }
                            scanned = true
                            Task { try? await api.scan() }
                        }
                        .disabled(scanned)
                    }
                    Button("Change server", role: .destructive) {
                        model.audio.stop()
                        model.server = nil
                    }
                }
                Section {
                    Text("Dimsum \(Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String ?? "")")
                        .foregroundStyle(.secondary)
                }
            }
            .navigationTitle("Settings")
        }
    }
}
