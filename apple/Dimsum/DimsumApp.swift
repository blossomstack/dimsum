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
    @State private var error: String?

    var body: some View {
        Group {
            if model.server == nil {
                ConnectView()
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
        .task(id: model.server) { await load() }
    }

    private func tabs(_ libraries: [Library]) -> some View {
        let video = libraries.filter { $0.kind != .music }
        let music = libraries.filter { $0.kind == .music }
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
        #if os(iOS)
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
        do {
            let found = try await api.libraries()
            model.libraries = found
            libraries = found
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
                Section("Server") {
                    Text(model.server?.absoluteString ?? "")
                    Button(scanned ? "Looking for new files…" : "Look for New Files") {
                        guard let api = model.api else { return }
                        scanned = true
                        Task { try? await api.scan() }
                    }
                    .disabled(scanned)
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
