import SwiftUI

/// First run on a new server: whoever sets it up becomes the owner.
struct OwnerSetupView: View {
    @Environment(AppModel.self) private var model
    @State private var name = ""
    @State private var code = ""
    @State private var again = ""
    @State private var busy = false
    @State private var error: String?

    var body: some View {
        Form {
            Section {
                VStack(spacing: 12) {
                    Image("Logo").resizable().frame(width: 72, height: 72).clipShape(.rect(cornerRadius: 16))
                    Text("Set up this server").font(.title2.bold())
                    Text("You'll be the owner: you see everything and decide what everyone else can watch.")
                        .multilineTextAlignment(.center).foregroundStyle(.secondary)
                }
                .frame(maxWidth: .infinity)
                .listRowBackground(Color.clear)
            }
            Section("Your name") {
                TextField("Name", text: $name).textContentType(.name)
            }
            Section {
                SecureField("Code", text: $code).textContentType(.newPassword)
                SecureField("Code again", text: $again).textContentType(.newPassword)
            } header: {
                Text("Owner code")
            } footer: {
                Text("At least 6 characters. You'll need it to sign in as the owner.")
            }
            if let error { Text(error).foregroundStyle(.red) }
            Section {
                Button {
                    Task { await create() }
                } label: {
                    Group { if busy { ProgressView() } else { Text("Create Owner") } }.frame(maxWidth: .infinity)
                }
                .buttonStyle(.borderedProminent)
                .disabled(busy || name.trimmingCharacters(in: .whitespaces).isEmpty || code.count < 6)
            }
            .listRowBackground(Color.clear)
            Section {
                Button("Use a Different Server", role: .destructive) { model.server = nil }
                    .frame(maxWidth: .infinity)
            }
            .listRowBackground(Color.clear)
        }
    }

    private func create() async {
        guard code == again else { error = "The two codes don't match."; return }
        guard let api = model.api else { return }
        busy = true
        defer { busy = false }
        do { model.signedIn(try await api.setup(name: name.trimmingCharacters(in: .whitespaces), code: code)) }
        catch { self.error = error.localizedDescription }
    }
}

/// Who's watching? Viewers without a PIN go straight in.
struct ViewerPickerView: View {
    @Environment(AppModel.self) private var model
    @State private var viewers: [Viewer]?
    @State private var asking: Viewer?
    @State private var error: String?

    var body: some View {
        NavigationStack {
            ScrollView {
                VStack(spacing: Self.spacing) {
                    Image("Logo").resizable().scaledToFit().frame(width: Self.logo).clipShape(.rect(cornerRadius: Self.logo * 0.22))
                        .accessibilityHidden(true)
                    Text("Who's watching?").font(DS.Font.display).foregroundStyle(.white)
                    if let viewers {
                        LazyVGrid(columns: columns(for: viewers.count), spacing: Self.spacing) {
                            ForEach(viewers) { v in
                                Button { pick(v) } label: { ViewerBadge(viewer: v, size: Self.badge) }
                                    .buttonStyle(ProfileButtonStyle())
                            }
                        }
                        .padding(.horizontal)
                        .tvFocusSection()
                    } else {
                        ProgressView()
                    }
                    if let error { Text(error).foregroundStyle(.red).multilineTextAlignment(.center) }
                    Button { model.server = nil } label: { Label("Change Server", systemImage: "server.rack") }
                        .dsButton(.secondary)
                        .padding(.top, Self.spacing / 2)
                }
                .padding()
                .padding(.top, Self.spacing)
                .frame(maxWidth: .infinity)
            }
            .background {
                ZStack {
                    DS.Color.canvas
                    RadialGradient(colors: [DS.Color.accent.opacity(0.22), .clear], center: .top, startRadius: 0, endRadius: 900)
                }
                .ignoresSafeArea()
            }
            .task { await load() }
            .refreshable { await load() }
            #if os(tvOS)
            // A tvOS sheet is too small for the number pad; Menu still closes this.
            .fullScreenCover(item: $asking) { CodeSheet(viewer: $0) }
            #else
            .sheet(item: $asking) { CodeSheet(viewer: $0) }
            #endif
        }
    }

    #if os(tvOS)
    private static let badge: CGFloat = 220
    private static let spacing: CGFloat = 60
    private static let logo: CGFloat = 96

    /// One centered row across the TV, up to six viewers a row.
    private func columns(for count: Int) -> [GridItem] {
        Array(repeating: GridItem(.fixed(Self.badge + 60), spacing: Self.spacing), count: min(max(count, 1), 6))
    }
    #else
    private static let badge: CGFloat = 96
    private static let spacing: CGFloat = 24
    private static let logo: CGFloat = 56

    private func columns(for count: Int) -> [GridItem] {
        [GridItem(.adaptive(minimum: 120), spacing: Self.spacing)]
    }
    #endif

    private func pick(_ v: Viewer) {
        guard let api = model.api else { return }
        if v.locked { asking = v; return }
        Task {
            do { model.signedIn(try await api.login(v, secret: nil)) }
            catch { self.error = error.localizedDescription }
        }
    }

    private func load() async {
        guard let api = model.api else { return }
        do { viewers = try await api.viewers() }
        catch { self.error = error.localizedDescription }
    }
}

/// A viewer's circle: lifts with a white ring when focused, the name brightening under it.
struct ProfileButtonStyle: ButtonStyle {
    func makeBody(configuration: Configuration) -> some View {
        Face(configuration: configuration)
    }

    private struct Face: View {
        let configuration: ButtonStyleConfiguration
        @Environment(\.isFocused) private var focused

        var body: some View {
            configuration.label
                .scaleEffect(focused ? 1.12 : (configuration.isPressed ? 0.95 : 1))
                .shadow(color: .black.opacity(focused ? 0.5 : 0), radius: 24, y: 14)
                .opacity(focused || !isTV ? 1 : 0.75)
                .animation(DS.Motion.focus, value: focused)
        }
    }
}

#if os(tvOS)
private let isTV = true
#else
private let isTV = false
#endif

struct ViewerBadge: View {
    let viewer: Viewer
    var size: CGFloat = 96
    /// Off in rows, where the name sits beside the circle.
    var named = true

    var body: some View {
        VStack(spacing: size > 120 ? 20 : 8) {
            Text(String(viewer.name.prefix(1)).uppercased())
                .font(.system(size: size * 0.42, weight: .bold))
                .foregroundStyle(.white)
                .frame(width: size, height: size)
                .background(
                    LinearGradient(colors: [Self.color(for: viewer.name), Self.color(for: viewer.name).opacity(0.55)],
                                   startPoint: .topLeading, endPoint: .bottomTrailing),
                    in: Circle())
                .overlay(Circle().strokeBorder(.white.opacity(0.25), lineWidth: 1))
                .overlay(alignment: .bottomTrailing) {
                    if viewer.locked {
                        Image(systemName: viewer.owner ? "key.fill" : "lock.fill")
                            .font(.caption.bold()).foregroundStyle(.white)
                            .padding(6).background(.black.opacity(0.55), in: Circle())
                    }
                }
            if named {
                Text(viewer.name).font(DS.Font.cardTitle).foregroundStyle(.white).lineLimit(1)
                if viewer.owner { Text("Owner").font(DS.Font.cardSubtitle).foregroundStyle(DS.Color.secondary) }
            }
        }
    }

    static func color(for name: String) -> Color {
        let palette: [Color] = [.orange, .pink, .purple, .blue, .teal, .green, .indigo, .red]
        let n = name.unicodeScalars.reduce(0) { ($0 &* 31 &+ Int($1.value)) & 0xFFFF }
        return palette[n % palette.count]
    }
}

/// The owner's code or a viewer's PIN.
struct CodeSheet: View {
    @Environment(AppModel.self) private var model
    @Environment(\.dismiss) private var dismiss
    let viewer: Viewer
    @State private var code = ""
    @State private var busy = false
    @State private var error: String?
    @FocusState private var focused: Bool

    var body: some View {
        NavigationStack {
            VStack(spacing: 20) {
                ViewerBadge(viewer: viewer, size: Self.badge)
                #if os(tvOS)
                if viewer.owner { field } else { PinPad(pin: $code) }
                #else
                field
                #endif
                if let error { Text(error).foregroundStyle(.red).multilineTextAlignment(.center) }
                Button {
                    Task { await signIn() }
                } label: {
                    Group { if busy { ProgressView() } else { Text("Sign In") } }.frame(maxWidth: Self.width)
                }
                .buttonStyle(.borderedProminent)
                .disabled(code.isEmpty || busy)
                #if !os(tvOS)
                Spacer()
                #endif
            }
            #if os(tvOS)
            // Full screen and centered; Menu goes back to the picker.
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            .background(.ultraThickMaterial)
            #else
            .padding(.top, 32)
            .padding()
            .toolbar { Button("Cancel") { dismiss() } }
            #endif
            .onAppear { focused = true }
        }
        .presentationDetents([.medium, .large])
    }

    #if os(tvOS)
    private static let width: CGFloat = 480
    private static let badge: CGFloat = 120
    #else
    private static let width: CGFloat = 280
    private static let badge: CGFloat = 72
    #endif

    private var field: some View {
        SecureField(viewer.owner ? "Owner code" : "PIN", text: $code)
            #if os(iOS)
            .keyboardType(viewer.owner ? .default : .numberPad)
            .textFieldStyle(.roundedBorder)
            #endif
            .textContentType(.password)
            .focused($focused)
            .onSubmit { Task { await signIn() } }
            .frame(maxWidth: Self.width)
    }

    private func signIn() async {
        guard let api = model.api, !code.isEmpty else { return }
        busy = true
        defer { busy = false }
        do {
            model.signedIn(try await api.login(viewer, secret: code))
            dismiss()
        } catch {
            self.error = error.localizedDescription
            code = ""
        }
    }
}

#if os(tvOS)
/// Digits picked with the remote, instead of the full-screen keyboard.
struct PinPad: View {
    @Binding var pin: String
    var maxLength = 8

    private let rows = [["1", "2", "3"], ["4", "5", "6"], ["7", "8", "9"]]

    var body: some View {
        VStack(spacing: 24) {
            HStack(spacing: 16) {
                ForEach(0..<max(pin.count, 4), id: \.self) { i in
                    Circle()
                        .fill(i < pin.count ? AnyShapeStyle(.primary) : AnyShapeStyle(.quaternary))
                        .frame(width: 20, height: 20)
                }
            }
            .frame(height: 28)
            .accessibilityElement()
            .accessibilityLabel("\(pin.count) digits")
            Grid(horizontalSpacing: 20, verticalSpacing: 20) {
                ForEach(rows, id: \.self) { row in
                    GridRow { ForEach(row, id: \.self) { key($0) } }
                }
                GridRow {
                    Button { pin = "" } label: { Image(systemName: "xmark").frame(width: 100, height: 60) }
                        .accessibilityLabel("Clear")
                        .disabled(pin.isEmpty)
                    key("0")
                    Button { pin = String(pin.dropLast()) } label: { Image(systemName: "delete.left").frame(width: 100, height: 60) }
                        .accessibilityLabel("Delete")
                        .disabled(pin.isEmpty)
                }
            }
            .font(.title2.monospacedDigit())
        }
        .focusSection()
    }

    private func key(_ digit: String) -> some View {
        Button { if pin.count < maxLength { pin += digit } } label: { Text(digit).frame(width: 100, height: 60) }
    }
}
#endif

#if os(tvOS)
let rowBadge: CGFloat = 60
#else
let rowBadge: CGFloat = 36
#endif

/// The owner's list of viewers.
struct ManageViewersView: View {
    @Environment(AppModel.self) private var model
    @State private var viewers: [Viewer] = []
    @State private var adding = false

    var body: some View {
        List {
            #if os(tvOS)
            // Toolbar buttons are hard to reach with the remote; this is a row like the rest.
            Section {
                NavigationLink {
                    ViewerEditor(viewer: nil) { Task { await load() } }
                } label: { Label("Add Viewer", systemImage: "plus") }
            }
            #endif
            Section {
                ForEach(viewers) { v in
                    NavigationLink {
                        ViewerEditor(viewer: v) { Task { await load() } }
                    } label: {
                        HStack(spacing: 12) {
                            ViewerBadge(viewer: v, size: rowBadge, named: false)
                            VStack(alignment: .leading) {
                                Text(v.name)
                                Text(v.owner ? "Owner · sees everything" : (v.locked ? "PIN" : "No PIN"))
                                    .font(.caption).foregroundStyle(.secondary)
                            }
                        }
                    }
                }
            } footer: {
                Text("Viewers see only the folders you choose for them. Their progress is their own.")
            }
        }
        .navigationTitle("Viewers")
        .hidesTabBarOnTV()
        #if !os(tvOS)
        .toolbar {
            Button { adding = true } label: { Label("Add Viewer", systemImage: "plus") }
        }
        .sheet(isPresented: $adding) {
            NavigationStack { ViewerEditor(viewer: nil) { Task { await load() } } }
        }
        #endif
        .task { await load() }
    }

    private func load() async {
        guard let api = model.api else { return }
        viewers = (try? await api.viewers()) ?? viewers
    }
}

/// Name, PIN and the registered folders of a viewer; for the owner, name and code.
struct ViewerEditor: View {
    @Environment(AppModel.self) private var model
    @Environment(\.dismiss) private var dismiss
    let viewer: Viewer?
    let saved: () -> Void
    @State private var name = ""
    @State private var usePin = false
    @State private var pin = ""
    @State private var libraries: Set<String> = []
    @State private var loaded = false
    @State private var busy = false
    @State private var error: String?
    @State private var confirmDelete = false

    private var isOwner: Bool { viewer?.owner == true }

    var body: some View {
        Form {
            Section("Name") { TextField("Name", text: $name) }
            if isOwner {
                Section {
                    SecureField("New code (leave empty to keep)", text: $pin)
                } header: { Text("Owner code") } footer: { Text("At least 6 characters.") }
            } else {
                Section {
                    Toggle("Require a PIN", isOn: $usePin)
                    if usePin {
                        SecureField(viewer?.locked == true ? "New PIN (leave empty to keep)" : "PIN, 4 to 8 digits", text: $pin)
                            #if os(iOS)
                            .keyboardType(.numberPad)
                            #endif
                    }
                } footer: {
                    Text("Without a PIN, anyone with the app can pick this viewer.")
                }
                Section {
                    ForEach(model.libraries) { lib in
                        Button {
                            if libraries.contains(lib.name) { libraries.remove(lib.name) } else { libraries.insert(lib.name) }
                        } label: {
                            HStack {
                                Label(lib.name, systemImage: "folder")
                                    .foregroundStyle(Color.primary)
                                Spacer()
                                if libraries.contains(lib.name) { Image(systemName: "checkmark").foregroundStyle(.tint) }
                            }
                            .contentShape(Rectangle())
                        }
                    }
                } header: {
                    Text("Can see")
                } footer: {
                    Text("Everything in the ticked folders, and nothing else.")
                }
            }
            if let error { Text(error).foregroundStyle(.red) }
            #if os(tvOS)
            // In the form rather than the toolbar, where the remote reaches it; Menu cancels.
            Section {
                Button("Save") { Task { await save() } }
                    .disabled(busy || name.trimmingCharacters(in: .whitespaces).isEmpty)
            }
            #endif
            if let viewer, !viewer.owner {
                Button("Remove Viewer", role: .destructive) { confirmDelete = true }
            }
        }
        .navigationTitle(viewer == nil ? "New Viewer" : (viewer?.name ?? ""))
        #if os(iOS)
        .navigationBarTitleDisplayMode(.inline)
        #endif
        #if !os(tvOS)
        .toolbar {
            if viewer == nil {
                ToolbarItem(placement: .cancellationAction) { Button("Cancel") { dismiss() } }
            }
            ToolbarItem(placement: .confirmationAction) {
                Button("Save") { Task { await save() } }
                    .disabled(busy || name.trimmingCharacters(in: .whitespaces).isEmpty)
            }
        }
        #endif
        .confirmationDialog("Remove \(viewer?.name ?? "")?", isPresented: $confirmDelete, titleVisibility: .visible) {
            Button("Remove", role: .destructive) { Task { await remove() } }
        } message: {
            Text("Their progress goes too.")
        }
        .task { await load() }
    }

    private func load() async {
        guard !loaded else { return }
        loaded = true
        guard let viewer else { return }
        name = viewer.name
        usePin = viewer.locked
        if let api = model.api, let full = try? await api.viewer(viewer.id) {
            libraries = Set(full.libraries ?? [])
        }
    }

    private func save() async {
        guard let api = model.api else { return }
        let pinChange: String? = if isOwner {
            pin.isEmpty ? nil : pin
        } else if !usePin {
            viewer?.locked == true ? "" : nil
        } else {
            pin.isEmpty ? nil : pin
        }
        if !isOwner, usePin, viewer?.locked != true, pin.isEmpty {
            error = "Type a PIN, or turn off Require a PIN."
            return
        }
        // Kept in the server's order, so it reads the same everywhere.
        let ordered = model.libraries.map(\.name).filter(libraries.contains)
        let change = API.ViewerChange(name: name.trimmingCharacters(in: .whitespaces), pin: pinChange, libraries: ordered)
        busy = true
        defer { busy = false }
        do {
            if let viewer { _ = try await api.updateViewer(viewer.id, change) }
            else { _ = try await api.createViewer(change) }
            saved()
            dismiss()
        } catch {
            self.error = error.localizedDescription
        }
    }

    private func remove() async {
        guard let api = model.api, let viewer else { return }
        do {
            try await api.deleteViewer(viewer.id)
            saved()
            dismiss()
        } catch { self.error = error.localizedDescription }
    }
}
