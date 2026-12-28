import SwiftUI
#if os(iOS)
import UIKit
#endif

/// Owner-only IPTV source management: add, edit, refresh, toggle, and delete M3U playlists & XMLTV EPG feeds.
struct IPTVSourcesView: View {
    @Environment(AppModel.self) private var model
    @State private var sources: [IptvSource] = []
    @State private var loaded = false
    @State private var error: String?
    @State private var editing: EditorTarget?
    @State private var refreshingIDs: Set<Int> = []
    @State private var deleting: IptvSource?

    private enum EditorTarget: Identifiable {
        case add
        case edit(IptvSource)

        var id: String {
            switch self {
            case .add: "add"
            case .edit(let s): "edit-\(s.id)"
            }
        }

        var source: IptvSource? {
            if case .edit(let s) = self { return s }
            return nil
        }
    }

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: DS.headerGap) {
                #if os(tvOS)
                VStack(alignment: .leading, spacing: 4) {
                    Button { editing = .add } label: {
                        HStack(spacing: 16) {
                            Image(systemName: "plus.circle.fill")
                                .frame(width: 40)
                                .opacity(0.85)
                            Text("Add Source")
                                .font(DS.Font.cardTitle)
                            Spacer()
                            Image(systemName: "chevron.right").opacity(0.4)
                        }
                        .frame(maxWidth: .infinity, alignment: .leading)
                    }
                    .buttonStyle(RowButtonStyle())
                }
                .padding(.vertical, 6)
                .background(DS.Color.raised, in: RoundedRectangle(cornerRadius: DS.radius + 4, style: .continuous))
                .overlay(
                    RoundedRectangle(cornerRadius: DS.radius + 4, style: .continuous)
                        .strokeBorder(DS.Color.hairline, lineWidth: 1)
                )
                .tvFocusSection()
                #endif

                if let error {
                    OnboardingErrorBanner(message: error)
                }

                if !loaded && sources.isEmpty {
                    ProgressView()
                        .tint(DS.Color.secondary)
                        .frame(maxWidth: .infinity, minHeight: 200)
                } else if sources.isEmpty {
                    VStack(spacing: 20) {
                        EmptyState(
                            title: "No IPTV sources",
                            message: "Add an M3U or M3U8 playlist URL to enable Live TV across your Apple TV and iPhone.",
                            symbol: "antenna.radiowaves.left.and.right"
                        )
                        Button { editing = .add } label: {
                            Label("Add Source", systemImage: "plus")
                        }
                        .dsButton(.primary)
                    }
                    .frame(maxWidth: .infinity)
                } else {
                    VStack(spacing: isTV ? 24 : 14) {
                        ForEach(sources) { source in
                            sourceCard(source)
                        }
                    }

                    Text("Enabled sources refresh automatically in the background. Live TV appears automatically whenever channels are available.")
                        .font(DS.Font.cardSubtitle)
                        .foregroundStyle(DS.Color.tertiary)
                        .padding(.horizontal, isTV ? 24 : 8)
                        .padding(.top, 4)
                }
            }
            .frame(maxWidth: 1000)
            .frame(maxWidth: .infinity)
            .pageMargins()
            .padding(.top, DS.headerGap)
            .padding(.bottom, DS.shelfGap)
        }
        .canvas()
        .miniPlayerClearance()
        .navigationTitle("IPTV Sources")
        .hidesTabBarOnTV()
        #if os(iOS)
        .toolbar {
            ToolbarItem(placement: .primaryAction) {
                Button { editing = .add } label: { Label("Add Source", systemImage: "plus") }
                    .accessibilityIdentifier("iptv-add-source")
            }
        }
        .sheet(item: $editing) { target in
            IPTVSourceEditorSheet(source: target.source) {
                Task { await reloadAll() }
            }
        }
        .refreshable { await reloadAll() }
        #else
        .fullScreenCover(item: $editing) { target in
            IPTVSourceEditorSheet(source: target.source) {
                Task { await reloadAll() }
            }
        }
        #endif
        .alert(
            "Delete \(deleting?.name ?? "Source")?",
            isPresented: Binding(get: { deleting != nil }, set: { if !$0 { deleting = nil } })
        ) {
            Button("Delete", role: .destructive) {
                if let target = deleting {
                    Task { await deleteSource(target) }
                }
            }
            Button("Cancel", role: .cancel) { deleting = nil }
        } message: {
            Text("All channels and EPG data from this source will be removed.")
        }
        .task { await load() }
    }

    private func sourceCard(_ source: IptvSource) -> some View {
        let isRefreshing = refreshingIDs.contains(source.id) || (source.enabled && source.lastRefreshed == nil && source.lastError == nil)
        let status = statusInfo(for: source, isRefreshing: isRefreshing)

        return VStack(alignment: .leading, spacing: isTV ? 20 : 12) {
            HStack(alignment: .top, spacing: 12) {
                VStack(alignment: .leading, spacing: 4) {
                    Text(source.name)
                        .font(DS.Font.shelfTitle)
                        .foregroundStyle(source.enabled ? DS.Color.primary : DS.Color.secondary)
                        .lineLimit(1)

                    Text(displayHost(source.url))
                        .font(DS.Font.cardSubtitle)
                        .foregroundStyle(DS.Color.tertiary)
                        .lineLimit(1)
                        .truncationMode(.middle)
                }

                Spacer(minLength: 8)

                #if os(iOS)
                Toggle("", isOn: Binding(
                    get: { source.enabled },
                    set: { enabled in Task { await toggleEnabled(source, enabled: enabled) } }
                ))
                .labelsHidden()
                .tint(DS.Color.accent)
                .accessibilityLabel("Enable \(source.name)")
                #endif
            }

            HStack(spacing: 8) {
                if isRefreshing {
                    ProgressView()
                        .controlSize(.mini)
                        .tint(.orange)
                } else {
                    Circle()
                        .fill(status.color)
                        .frame(width: isTV ? 10 : 8, height: isTV ? 10 : 8)
                }
                Text(status.text)
                    .font(DS.Font.cardSubtitle)
                    .foregroundStyle(status.isError ? Color.red.opacity(0.95) : DS.Color.secondary)
                    .lineLimit(2)
            }

            Divider().overlay(DS.Color.hairline)

            HStack(spacing: isTV ? 16 : 10) {
                Button {
                    Task { await refreshSource(source) }
                } label: {
                    Label("Refresh", systemImage: "arrow.clockwise")
                }
                .buttonStyle(SourceActionButtonStyle())
                .disabled(isRefreshing || !source.enabled)

                #if os(tvOS)
                Button {
                    Task { await toggleEnabled(source, enabled: !source.enabled) }
                } label: {
                    Label(source.enabled ? "Disable" : "Enable", systemImage: source.enabled ? "pause.circle" : "play.circle")
                }
                .buttonStyle(SourceActionButtonStyle())
                #endif

                Button {
                    editing = .edit(source)
                } label: {
                    Label("Edit", systemImage: "pencil")
                }
                .buttonStyle(SourceActionButtonStyle())

                Spacer(minLength: 0)

                Button(role: .destructive) {
                    deleting = source
                } label: {
                    Label("Delete", systemImage: "trash")
                }
                .buttonStyle(SourceActionButtonStyle(destructive: true))
            }
        }
        .padding(isTV ? 28 : 16)
        .background(DS.Color.raised, in: RoundedRectangle(cornerRadius: DS.radius + 4, style: .continuous))
        .overlay(
            RoundedRectangle(cornerRadius: DS.radius + 4, style: .continuous)
                .strokeBorder(DS.Color.hairline, lineWidth: 1)
        )
        .tvFocusSection()
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("iptv-source:\(source.name)")
    }

    private func statusInfo(for source: IptvSource, isRefreshing: Bool) -> (color: Color, text: String, isError: Bool) {
        if !source.enabled {
            return (DS.Color.tertiary, "Disabled", false)
        }
        if isRefreshing {
            return (.orange, "Syncing channels…", false)
        }
        if let err = source.lastError, !err.isEmpty {
            return (.red, err, true)
        }
        let count = "\(source.channelCount) \(source.channelCount == 1 ? "channel" : "channels")"
        if let ts = source.lastRefreshed {
            let rel = RelativeDateTimeFormatter.shortRelative.localizedString(for: Date(timeIntervalSince1970: Double(ts)), relativeTo: Date())
            return (.green, "\(count) · Updated \(rel)", false)
        }
        return (.green, count, false)
    }

    private func displayHost(_ raw: String) -> String {
        guard let url = URL(string: raw), let host = url.host() else { return raw }
        let path = url.path
        return path.isEmpty || path == "/" ? host : "\(host)\(path)"
    }

    private func load() async {
        guard let api = model.api else { return }
        error = nil
        do {
            sources = try await api.iptvSources()
            loaded = true
        } catch {
            self.error = error.localizedDescription
            loaded = true
        }
    }

    private func reloadAll() async {
        await load()
        await model.loadIPTV(includeSources: true)
    }

    private func refreshSource(_ source: IptvSource) async {
        guard let api = model.api else { return }
        refreshingIDs.insert(source.id)
        error = nil
        do {
            try await api.refreshIptvSource(source.id)
            try? await Task.sleep(for: .seconds(1.5))
            await reloadAll()
        } catch {
            self.error = error.localizedDescription
        }
        refreshingIDs.remove(source.id)
    }

    private func toggleEnabled(_ source: IptvSource, enabled: Bool) async {
        guard let api = model.api else { return }
        error = nil
        do {
            _ = try await api.updateIptvSource(source.id, IptvSourceUpdate(enabled: enabled))
            await reloadAll()
        } catch {
            self.error = error.localizedDescription
        }
    }

    private func deleteSource(_ source: IptvSource) async {
        guard let api = model.api else { return }
        error = nil
        do {
            try await api.deleteIptvSource(source.id)
            deleting = nil
            await reloadAll()
        } catch {
            self.error = error.localizedDescription
        }
    }

    #if os(tvOS)
    private let isTV = true
    #else
    private let isTV = false
    #endif
}

private extension RelativeDateTimeFormatter {
    static let shortRelative: RelativeDateTimeFormatter = {
        let f = RelativeDateTimeFormatter()
        f.unitsStyle = .abbreviated
        return f
    }()
}

/// Compact pill-style action button inside an IPTV source card.
private struct SourceActionButtonStyle: ButtonStyle {
    var destructive = false

    func makeBody(configuration: Configuration) -> some View {
        Face(configuration: configuration, destructive: destructive)
    }

    private struct Face: View {
        let configuration: ButtonStyleConfiguration
        let destructive: Bool
        @Environment(\.isFocused) private var focused
        @Environment(\.isEnabled) private var enabled

        var body: some View {
            configuration.label
                .font(.system(isTV ? .callout : .subheadline, weight: .semibold))
                .padding(.horizontal, isTV ? 22 : 12)
                .padding(.vertical, isTV ? 12 : 8)
                .foregroundStyle(
                    focused
                        ? (destructive ? Color.white : Color.black)
                        : (destructive ? Color.red.opacity(0.92) : DS.Color.primary)
                )
                .background(
                    RoundedRectangle(cornerRadius: isTV ? 12 : 10, style: .continuous)
                        .fill(
                            focused
                                ? (destructive ? Color.red : Color.white)
                                : (destructive ? Color.red.opacity(0.14) : Color.white.opacity(0.10))
                        )
                )
                .scaleEffect(focused ? 1.06 : (configuration.isPressed ? 0.96 : 1))
                .opacity(enabled ? 1 : 0.45)
                .animation(DS.Motion.focus, value: focused)
        }

        #if os(tvOS)
        private let isTV = true
        #else
        private let isTV = false
        #endif
    }
}

// MARK: Add / Edit IPTV Source Sheet

struct IPTVSourceEditorSheet: View {
    @Environment(AppModel.self) private var model
    @Environment(\.dismiss) private var dismiss

    let source: IptvSource?
    let saved: () -> Void

    @State private var name: String
    @State private var url: String
    @State private var epgUrl: String
    @State private var refreshSecs: Int
    @State private var showAdvanced: Bool
    @State private var busy = false
    @State private var error: String?
    @FocusState private var focusedField: Field?

    private enum Field { case name, url, epg }

    private static let refreshOptions: [(label: String, secs: Int)] = [
        ("1 hr", 3600),
        ("6 hr", 21600),
        ("12 hr", 43200),
        ("24 hr", 86400),
    ]

    init(source: IptvSource?, saved: @escaping () -> Void) {
        self.source = source
        self.saved = saved
        _name = State(initialValue: source?.name ?? "")
        _url = State(initialValue: source?.url ?? "")
        _epgUrl = State(initialValue: source?.epgUrl ?? "")
        _refreshSecs = State(initialValue: source?.refreshSecs ?? 21600)
        _showAdvanced = State(initialValue: (source?.epgUrl?.isEmpty == false))
    }

    private var isValid: Bool {
        !name.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty &&
        !url.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
    }

    var body: some View {
        NavigationStack {
            ScrollView {
                VStack(alignment: .leading, spacing: Self.sectionGap) {
                    VStack(alignment: .leading, spacing: 6) {
                        Text(source == nil ? "Add IPTV Source" : "Edit IPTV Source")
                            .font(Self.titleFont)
                            .foregroundStyle(DS.Color.primary)
                        Text("Enter an M3U or M3U8 playlist URL. Dimsum indexes the channels and keeps them refreshed.")
                            .font(DS.Font.meta)
                            .foregroundStyle(DS.Color.secondary)
                    }
                    .padding(.top, Self.topPadding)

                    // Name + Playlist URL card
                    VStack(alignment: .leading, spacing: Self.inputGap) {
                        fieldLabel("SOURCE NAME")
                        TextField("e.g. Home TV", text: $name)
                            .autocorrectionDisabled()
                            .focused($focusedField, equals: .name)
                            .inputBox(focused: focusedField == .name)

                        HStack {
                            fieldLabel("PLAYLIST URL (M3U / M3U8)")
                            Spacer()
                            #if os(iOS)
                            pasteButton { pasted in
                                url = pasted
                            }
                            #endif
                        }
                        .padding(.top, 4)

                        TextField("", text: $url, prompt: Text("https://example.com/playlist.m3u8").foregroundStyle(DS.Color.tertiary))
                            .textContentType(.URL)
                            .autocorrectionDisabled()
                            #if os(iOS)
                            .textInputAutocapitalization(.never)
                            .keyboardType(.URL)
                            #endif
                            .focused($focusedField, equals: .url)
                            .inputBox(focused: focusedField == .url)
                    }
                    .padding(Self.cardInset)
                    .background(DS.Color.raised, in: RoundedRectangle(cornerRadius: DS.radius + 4, style: .continuous))
                    .overlay(
                        RoundedRectangle(cornerRadius: DS.radius + 4, style: .continuous)
                            .strokeBorder(DS.Color.hairline, lineWidth: 1)
                    )
                    .tvFocusSection()

                    // Collapsible EPG & Refresh card
                    VStack(alignment: .leading, spacing: Self.inputGap) {
                        Button {
                            withAnimation(DS.Motion.focus) { showAdvanced.toggle() }
                        } label: {
                            HStack {
                                Label("EPG & Refresh Interval", systemImage: "calendar.badge.clock")
                                    .font(DS.Font.cardTitle)
                                Spacer()
                                Text(showAdvanced ? "Hide" : "Optional")
                                    .font(DS.Font.cardSubtitle)
                                    .foregroundStyle(DS.Color.tertiary)
                                Image(systemName: showAdvanced ? "chevron.up" : "chevron.down")
                                    .font(.caption.weight(.semibold))
                                    .foregroundStyle(DS.Color.secondary)
                            }
                            .frame(maxWidth: .infinity, alignment: .leading)
                        }
                        .buttonStyle(RowButtonStyle())

                        if showAdvanced {
                            HStack {
                                fieldLabel("XMLTV EPG URL (OPTIONAL)")
                                Spacer()
                                #if os(iOS)
                                pasteButton { pasted in
                                    epgUrl = pasted
                                }
                                #endif
                            }
                            .padding(.top, 4)

                            TextField("", text: $epgUrl, prompt: Text("https://example.com/epg.xml").foregroundStyle(DS.Color.tertiary))
                                .textContentType(.URL)
                                .autocorrectionDisabled()
                                #if os(iOS)
                                .textInputAutocapitalization(.never)
                                .keyboardType(.URL)
                                #endif
                                .focused($focusedField, equals: .epg)
                                .inputBox(focused: focusedField == .epg)

                            fieldLabel("REFRESH EVERY")
                                .padding(.top, 6)

                            HStack(spacing: isTV ? 14 : 8) {
                                ForEach(Self.refreshOptions, id: \.secs) { opt in
                                    Button(opt.label) { refreshSecs = opt.secs }
                                        .buttonStyle(PillButtonStyle(selected: refreshSecs == opt.secs))
                                }
                            }
                            .wideFocusRow()
                        }
                    }
                    .padding(Self.cardInset)
                    .background(DS.Color.raised, in: RoundedRectangle(cornerRadius: DS.radius + 4, style: .continuous))
                    .overlay(
                        RoundedRectangle(cornerRadius: DS.radius + 4, style: .continuous)
                            .strokeBorder(DS.Color.hairline, lineWidth: 1)
                    )
                    .tvFocusSection()

                    if let error {
                        OnboardingErrorBanner(message: error)
                    }

                    VStack(spacing: Self.inputGap) {
                        Button {
                            Task { await save() }
                        } label: {
                            Group {
                                if busy {
                                    ProgressView()
                                } else {
                                    Text(source == nil ? "Add Source" : "Save Changes")
                                }
                            }
                            .frame(maxWidth: .infinity)
                        }
                        .dsButton(.primary)
                        .disabled(busy || !isValid)

                        #if os(tvOS)
                        Button {
                            dismiss()
                        } label: {
                            Text("Cancel")
                                .frame(maxWidth: .infinity)
                        }
                        .dsButton(.secondary)
                        #endif
                    }
                    .tvFocusSection()
                }
                .padding(.horizontal, DS.margin)
                .padding(.bottom, DS.shelfGap)
                .frame(maxWidth: Self.width)
                .frame(maxWidth: .infinity)
            }
            .onboardingBackdrop()
            #if os(iOS)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { dismiss() }
                        .foregroundStyle(DS.Color.primary)
                }
            }
            #endif
        }
        .preferredColorScheme(.dark)
        .onChange(of: name) { _, _ in if error != nil { error = nil } }
        .onChange(of: url) { _, _ in if error != nil { error = nil } }
        .onChange(of: epgUrl) { _, _ in if error != nil { error = nil } }
    }

    private func fieldLabel(_ text: String) -> some View {
        Text(text)
            .font(DS.Font.eyebrow)
            .kerning(1)
            .foregroundStyle(DS.Color.tertiary)
    }

    #if os(iOS)
    private func pasteButton(_ apply: @escaping (String) -> Void) -> some View {
        Button {
            if let text = UIPasteboard.general.string?.trimmingCharacters(in: .whitespacesAndNewlines), !text.isEmpty {
                apply(text)
            }
        } label: {
            Label("Paste", systemImage: "doc.on.clipboard")
                .font(.caption.weight(.semibold))
                .foregroundStyle(DS.Color.accent)
        }
        .buttonStyle(.plain)
    }
    #endif

    private func save() async {
        guard let api = model.api else { return }
        let trimmedName = name.trimmingCharacters(in: .whitespacesAndNewlines)
        let trimmedURL = url.trimmingCharacters(in: .whitespacesAndNewlines)
        let trimmedEPG = epgUrl.trimmingCharacters(in: .whitespacesAndNewlines)

        guard !trimmedName.isEmpty else {
            error = "Enter a name for this source."
            return
        }
        guard let parsed = URL(string: trimmedURL),
              let scheme = parsed.scheme?.lowercased(),
              scheme == "http" || scheme == "https",
              parsed.host()?.isEmpty == false else {
            error = "Playlist URL must be a valid http:// or https:// address."
            return
        }
        if !trimmedEPG.isEmpty {
            guard let parsedEPG = URL(string: trimmedEPG),
                  let epgScheme = parsedEPG.scheme?.lowercased(),
                  epgScheme == "http" || epgScheme == "https",
                  parsedEPG.host()?.isEmpty == false else {
                error = "EPG URL must be a valid http:// or https:// address."
                return
            }
        }

        busy = true
        defer { busy = false }
        do {
            if let existing = source {
                let epgChange: String?? = trimmedEPG.isEmpty ? .some(nil) : .some(trimmedEPG)
                _ = try await api.updateIptvSource(
                    existing.id,
                    IptvSourceUpdate(
                        name: trimmedName,
                        url: trimmedURL,
                        epgUrl: epgChange,
                        refreshSecs: refreshSecs
                    )
                )
            } else {
                _ = try await api.createIptvSource(
                    IptvSourceCreate(
                        name: trimmedName,
                        url: trimmedURL,
                        epgUrl: trimmedEPG.isEmpty ? nil : trimmedEPG,
                        refreshSecs: refreshSecs
                    )
                )
            }
            saved()
            dismiss()
        } catch {
            self.error = error.localizedDescription
        }
    }

    #if os(tvOS)
    private let isTV = true
    private static let width: CGFloat = 860
    private static let topPadding: CGFloat = 48
    private static let sectionGap: CGFloat = 28
    private static let cardInset: CGFloat = 24
    private static let inputGap: CGFloat = 18
    private static let titleFont = DS.Font.display
    #else
    private let isTV = false
    private static let width: CGFloat = 520
    private static let topPadding: CGFloat = 12
    private static let sectionGap: CGFloat = 20
    private static let cardInset: CGFloat = 16
    private static let inputGap: CGFloat = 12
    private static let titleFont = DS.Font.pageTitle
    #endif
}

private extension View {
    @ViewBuilder func inputBox(focused: Bool) -> some View {
        #if os(iOS)
        self
            .font(DS.Font.body)
            .foregroundStyle(DS.Color.primary)
            .padding(.horizontal, 14)
            .padding(.vertical, 12)
            .background(
                RoundedRectangle(cornerRadius: DS.radius, style: .continuous)
                    .fill(Color.white.opacity(0.06))
            )
            .overlay(
                RoundedRectangle(cornerRadius: DS.radius, style: .continuous)
                    .strokeBorder(focused ? Color.white.opacity(0.45) : DS.Color.hairline, lineWidth: 1)
            )
        #else
        self
        #endif
    }
}
