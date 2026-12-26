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
                VStack(spacing: 28) {
                    Text("Who's watching?").font(.largeTitle.bold()).padding(.top, 40)
                    if let viewers {
                        LazyVGrid(columns: [GridItem(.adaptive(minimum: 120), spacing: 24)], spacing: 24) {
                            ForEach(viewers) { v in
                                Button { pick(v) } label: { ViewerBadge(viewer: v) }
                                    .buttonStyle(.plain)
                            }
                        }
                        .padding(.horizontal)
                    } else {
                        ProgressView()
                    }
                    if let error { Text(error).foregroundStyle(.red).multilineTextAlignment(.center) }
                }
                .padding()
            }
            .toolbar {
                Button("Change Server") { model.server = nil }
            }
            .task { await load() }
            .refreshable { await load() }
            .sheet(item: $asking) { CodeSheet(viewer: $0) }
        }
    }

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

struct ViewerBadge: View {
    let viewer: Viewer
    var size: CGFloat = 96

    var body: some View {
        VStack(spacing: 8) {
            Text(String(viewer.name.prefix(1)).uppercased())
                .font(.system(size: size * 0.42, weight: .bold))
                .foregroundStyle(.white)
                .frame(width: size, height: size)
                .background(Self.color(for: viewer.name).gradient, in: Circle())
                .overlay(alignment: .bottomTrailing) {
                    if viewer.locked {
                        Image(systemName: viewer.owner ? "key.fill" : "lock.fill")
                            .font(.caption.bold()).foregroundStyle(.white)
                            .padding(6).background(.black.opacity(0.55), in: Circle())
                    }
                }
            Text(viewer.name).font(.headline).lineLimit(1)
            if viewer.owner { Text("Owner").font(.caption).foregroundStyle(.secondary) }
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
                ViewerBadge(viewer: viewer, size: 72)
                SecureField(viewer.owner ? "Owner code" : "PIN", text: $code)
                    #if os(iOS)
                    .keyboardType(viewer.owner ? .default : .numberPad)
                    .textFieldStyle(.roundedBorder)
                    #endif
                    .textContentType(.password)
                    .focused($focused)
                    .onSubmit { Task { await signIn() } }
                    .frame(maxWidth: 280)
                if let error { Text(error).foregroundStyle(.red).multilineTextAlignment(.center) }
                Button {
                    Task { await signIn() }
                } label: {
                    Group { if busy { ProgressView() } else { Text("Sign In") } }.frame(maxWidth: 280)
                }
                .buttonStyle(.borderedProminent)
                .disabled(code.isEmpty || busy)
                Spacer()
            }
            .padding(.top, 32)
            .padding()
            .toolbar { Button("Cancel") { dismiss() } }
            .onAppear { focused = true }
        }
        .presentationDetents([.medium, .large])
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

/// The owner's list of viewers.
struct ManageViewersView: View {
    @Environment(AppModel.self) private var model
    @State private var viewers: [Viewer] = []
    @State private var adding = false

    var body: some View {
        List {
            Section {
                ForEach(viewers) { v in
                    NavigationLink {
                        ViewerEditor(viewer: v) { Task { await load() } }
                    } label: {
                        HStack(spacing: 12) {
                            ViewerBadge(viewer: v, size: 36).labelsHidden()
                                .frame(width: 44)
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
        .toolbar {
            Button { adding = true } label: { Label("Add Viewer", systemImage: "plus") }
        }
        .sheet(isPresented: $adding) {
            NavigationStack { ViewerEditor(viewer: nil) { Task { await load() } } }
        }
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
            if let viewer, !viewer.owner {
                Button("Remove Viewer", role: .destructive) { confirmDelete = true }
            }
        }
        .navigationTitle(viewer == nil ? "New Viewer" : (viewer?.name ?? ""))
        #if os(iOS)
        .navigationBarTitleDisplayMode(.inline)
        #endif
        .toolbar {
            if viewer == nil {
                ToolbarItem(placement: .cancellationAction) { Button("Cancel") { dismiss() } }
            }
            ToolbarItem(placement: .confirmationAction) {
                Button("Save") { Task { await save() } }
                    .disabled(busy || name.trimmingCharacters(in: .whitespaces).isEmpty)
            }
        }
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
