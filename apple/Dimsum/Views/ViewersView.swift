import SwiftUI

// MARK: Shared onboarding chrome

extension View {
    /// Dark cinema canvas with a warm ambient top glow for onboarding, sign-in, and PIN screens.
    func onboardingBackdrop() -> some View {
        background {
            ZStack {
                DS.Color.canvas
                RadialGradient(
                    colors: [DS.Color.accent.opacity(0.20), .clear],
                    center: .top,
                    startRadius: 0,
                    endRadius: isTV ? 900 : 520
                )
            }
            .ignoresSafeArea()
        }
    }
}

/// Subtle, legible error banner on the dark canvas.
struct OnboardingErrorBanner: View {
    let message: String

    var body: some View {
        HStack(spacing: 12) {
            Image(systemName: "exclamationmark.triangle.fill")
                .foregroundStyle(.red)
                .accessibilityHidden(true)
            Text(message)
                .font(DS.Font.meta)
                .foregroundStyle(.white)
                .multilineTextAlignment(.leading)
        }
        .padding(.horizontal, isTV ? 24 : 14)
        .padding(.vertical, isTV ? 16 : 12)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(Color.red.opacity(0.16), in: RoundedRectangle(cornerRadius: DS.radius, style: .continuous))
        .overlay(
            RoundedRectangle(cornerRadius: DS.radius, style: .continuous)
                .strokeBorder(Color.red.opacity(0.38), lineWidth: 1)
        )
    }
}

// MARK: First-time Owner Setup

/// First run on a new server: whoever sets it up becomes the owner.
struct OwnerSetupView: View {
    @Environment(AppModel.self) private var model
    @State private var name = ""
    @State private var code = ""
    @State private var again = ""
    @State private var busy = false
    @State private var error: String?
    @FocusState private var focusedField: Field?

    private enum Field { case name, code, again }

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
                    Text("Set up this server")
                        .font(Self.titleFont)
                        .foregroundStyle(DS.Color.primary)
                        .multilineTextAlignment(.center)
                    Text("You'll be the owner: you see everything and decide what everyone else can watch.")
                        .font(DS.Font.meta)
                        .foregroundStyle(DS.Color.secondary)
                        .multilineTextAlignment(.center)
                }
                .padding(.top, Self.topPadding)

                VStack(alignment: .leading, spacing: 10) {
                    Text("YOUR NAME")
                        .font(DS.Font.eyebrow)
                        .kerning(1)
                        .foregroundStyle(DS.Color.tertiary)
                        .padding(.horizontal, Self.cardInset)

                    TextField("Name", text: $name)
                        .textContentType(.name)
                        .focused($focusedField, equals: .name)
                        .styledInput(focused: focusedField == .name)
                        .padding(Self.cardInset)
                        .background(DS.Color.raised, in: RoundedRectangle(cornerRadius: DS.radius + 4, style: .continuous))
                        .overlay(
                            RoundedRectangle(cornerRadius: DS.radius + 4, style: .continuous)
                                .strokeBorder(DS.Color.hairline, lineWidth: 1)
                        )
                        .tvFocusSection()
                }

                VStack(alignment: .leading, spacing: 10) {
                    Text("OWNER CODE")
                        .font(DS.Font.eyebrow)
                        .kerning(1)
                        .foregroundStyle(DS.Color.tertiary)
                        .padding(.horizontal, Self.cardInset)

                    VStack(spacing: Self.inputGap) {
                        SecureField("Code", text: $code)
                            .textContentType(.newPassword)
                            .focused($focusedField, equals: .code)
                            .styledInput(focused: focusedField == .code)
                        SecureField("Code again", text: $again)
                            .textContentType(.newPassword)
                            .focused($focusedField, equals: .again)
                            .styledInput(focused: focusedField == .again)
                            .onSubmit { Task { await create() } }
                    }
                    .padding(Self.cardInset)
                    .background(DS.Color.raised, in: RoundedRectangle(cornerRadius: DS.radius + 4, style: .continuous))
                    .overlay(
                        RoundedRectangle(cornerRadius: DS.radius + 4, style: .continuous)
                            .strokeBorder(DS.Color.hairline, lineWidth: 1)
                    )
                    .tvFocusSection()

                    Text("At least 6 characters. You'll need it to sign in as the owner.")
                        .font(DS.Font.cardSubtitle)
                        .foregroundStyle(DS.Color.tertiary)
                        .padding(.horizontal, Self.cardInset)
                }

                if let error {
                    OnboardingErrorBanner(message: error)
                }

                VStack(spacing: Self.inputGap) {
                    Button {
                        Task { await create() }
                    } label: {
                        Group { if busy { ProgressView() } else { Text("Create Owner") } }
                            .frame(maxWidth: .infinity)
                    }
                    .dsButton(.primary)
                    .disabled(busy || name.trimmingCharacters(in: .whitespaces).isEmpty || code.count < 6)

                    Button {
                        model.server = nil
                    } label: {
                        Text("Use a Different Server")
                            .frame(maxWidth: .infinity)
                    }
                    .dsButton(.secondary)
                }
                .tvFocusSection()
            }
            .padding(.horizontal, DS.margin)
            .padding(.bottom, DS.shelfGap)
            .frame(maxWidth: Self.width)
            .frame(maxWidth: .infinity)
        }
        .onboardingBackdrop()
        .onChange(of: code) { _, _ in if error != nil { error = nil } }
        .onChange(of: again) { _, _ in if error != nil { error = nil } }
    }

    #if os(tvOS)
    private static let width: CGFloat = 860
    private static let logo: CGFloat = 96
    private static let topPadding: CGFloat = 48
    private static let sectionGap: CGFloat = 32
    private static let heroGap: CGFloat = 14
    private static let cardInset: CGFloat = 24
    private static let inputGap: CGFloat = 20
    private static let titleFont = DS.Font.display
    #else
    private static let width: CGFloat = 480
    private static let logo: CGFloat = 72
    private static let topPadding: CGFloat = 36
    private static let sectionGap: CGFloat = 22
    private static let heroGap: CGFloat = 10
    private static let cardInset: CGFloat = 14
    private static let inputGap: CGFloat = 12
    private static let titleFont = DS.Font.pageTitle
    #endif

    private func create() async {
        guard code == again else { error = "The two codes don't match."; return }
        guard let api = model.api else { return }
        busy = true
        defer { busy = false }
        do { model.signedIn(try await api.setup(name: name.trimmingCharacters(in: .whitespaces), code: code)) }
        catch { self.error = error.localizedDescription }
    }
}

// MARK: Who's Watching (Profile Picker)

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
                    VStack(spacing: Self.headerGap) {
                        Image("Logo")
                            .resizable()
                            .scaledToFit()
                            .frame(width: Self.logo, height: Self.logo)
                            .clipShape(.rect(cornerRadius: Self.logo * 0.22, style: .continuous))
                            .overlay(
                                RoundedRectangle(cornerRadius: Self.logo * 0.22, style: .continuous)
                                    .strokeBorder(DS.Color.hairline, lineWidth: 1)
                            )
                            .shadow(color: .black.opacity(0.4), radius: 20, y: 10)
                            .accessibilityHidden(true)
                        Text("Who's watching?")
                            .font(DS.Font.display)
                            .foregroundStyle(DS.Color.primary)
                        if let host = model.server?.host() {
                            Text(host)
                                .font(DS.Font.cardSubtitle)
                                .foregroundStyle(DS.Color.tertiary)
                        }
                    }

                    if let viewers {
                        LazyVGrid(columns: columns(for: viewers.count), spacing: Self.gridSpacing) {
                            ForEach(viewers) { v in
                                Button { pick(v) } label: { ViewerBadge(viewer: v, size: Self.badge) }
                                    .buttonStyle(ProfileButtonStyle())
                            }
                        }
                        .padding(.horizontal, DS.margin)
                        .padding(.vertical, Self.gridPadV)
                        .tvFocusSection()
                    } else {
                        ProgressView()
                            .tint(DS.Color.secondary)
                            .padding(.vertical, Self.spacing)
                    }

                    if let error {
                        OnboardingErrorBanner(message: error)
                            .frame(maxWidth: isTV ? 760 : 440)
                            .padding(.horizontal, DS.margin)
                    }

                    Button { model.server = nil } label: {
                        Label("Change Server", systemImage: "server.rack")
                    }
                    .dsButton(.secondary)
                    .padding(.top, Self.spacing * 0.25)
                }
                .padding(.top, Self.topPadding)
                .padding(.bottom, DS.shelfGap)
                .frame(maxWidth: .infinity)
            }
            .onboardingBackdrop()
            .task { await load() }
            #if !os(tvOS)
            .refreshable { await load() }
            #endif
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
    private static let spacing: CGFloat = 56
    private static let headerGap: CGFloat = 18
    private static let gridSpacing: CGFloat = 56
    private static let gridPadV: CGFloat = 24
    private static let topPadding: CGFloat = 80
    private static let logo: CGFloat = 92

    /// One centered row across the TV, up to six viewers a row.
    private func columns(for count: Int) -> [GridItem] {
        Array(repeating: GridItem(.fixed(Self.badge + 60), spacing: Self.gridSpacing), count: min(max(count, 1), 6))
    }
    #else
    private static let badge: CGFloat = 104
    private static let spacing: CGFloat = 28
    private static let headerGap: CGFloat = 12
    private static let gridSpacing: CGFloat = 24
    private static let gridPadV: CGFloat = 12
    private static let topPadding: CGFloat = 48
    private static let logo: CGFloat = 60

    private func columns(for count: Int) -> [GridItem] {
        let cols = min(max(count, 1), 3)
        return Array(repeating: GridItem(.flexible(minimum: 100, maximum: 150), spacing: Self.gridSpacing), count: cols)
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

/// A viewer's circle: lifts with a white ring and glow when focused on tvOS, dimming unfocused siblings.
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
                .shadow(color: .black.opacity(focused ? 0.55 : 0.2), radius: focused ? 28 : 10, y: focused ? 16 : 6)
                .opacity(focused || !isTV ? 1 : 0.72)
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
    @Environment(\.isFocused) private var focused

    private var lockBadgeSize: CGFloat {
        size > 140 ? 46 : (size > 80 ? 28 : 20)
    }

    var body: some View {
        let accentColor = Self.color(for: viewer.name)
        VStack(spacing: size > 120 ? 20 : 10) {
            Text(String(viewer.name.prefix(1)).uppercased())
                .font(.system(size: size * 0.42, weight: .bold, design: .rounded))
                .foregroundStyle(.white)
                .frame(width: size, height: size)
                .background(
                    LinearGradient(
                        colors: [accentColor, accentColor.opacity(0.55)],
                        startPoint: .topLeading,
                        endPoint: .bottomTrailing
                    ),
                    in: Circle()
                )
                .overlay(
                    Circle()
                        .strokeBorder(
                            focused && isTV ? Color.white : Color.white.opacity(0.24),
                            lineWidth: focused && isTV ? 5 : 1.5
                        )
                )
                .shadow(
                    color: focused && isTV ? accentColor.opacity(0.45) : .clear,
                    radius: 26,
                    y: 4
                )
                .overlay(alignment: .bottomTrailing) {
                    if viewer.locked && size >= 60 {
                        Image(systemName: viewer.owner ? "key.fill" : "lock.fill")
                            .font(.system(size: lockBadgeSize * 0.45, weight: .bold))
                            .foregroundStyle(.white)
                            .frame(width: lockBadgeSize, height: lockBadgeSize)
                            .background(DS.Color.canvas.opacity(0.92), in: Circle())
                            .overlay(
                                Circle()
                                    .strokeBorder(
                                        focused && isTV ? Color.white : DS.Color.hairline,
                                        lineWidth: size > 140 ? 2.5 : 1.5
                                    )
                            )
                            .offset(x: size > 140 ? -6 : -2, y: size > 140 ? -6 : -2)
                            .accessibilityHidden(true)
                    }
                }
            if named {
                VStack(spacing: 4) {
                    Text(viewer.name)
                        .font(size > 140 ? DS.Font.shelfTitle : DS.Font.cardTitle)
                        .foregroundStyle(DS.Color.primary)
                        .lineLimit(1)
                    if viewer.owner {
                        Text("Owner")
                            .font(DS.Font.cardSubtitle)
                            .foregroundStyle(DS.Color.secondary)
                    }
                }
            }
        }
    }

    static func color(for name: String) -> Color {
        let palette: [Color] = [.orange, .pink, .purple, .blue, .teal, .green, .indigo, .red]
        let n = name.unicodeScalars.reduce(0) { ($0 &* 31 &+ Int($1.value)) & 0xFFFF }
        return palette[n % palette.count]
    }
}

// MARK: PIN & Owner Code Entry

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
            VStack(spacing: Self.spacing) {
                VStack(spacing: isTV ? 14 : 10) {
                    ViewerBadge(viewer: viewer, size: Self.badge)
                    Text(viewer.owner ? "Enter your owner code" : "Enter your PIN")
                        .font(DS.Font.meta)
                        .foregroundStyle(DS.Color.secondary)
                }

                #if os(tvOS)
                if viewer.owner {
                    field
                } else {
                    PinPad(pin: $code, hasError: error != nil)
                }
                #else
                if !viewer.owner {
                    PinDots(count: code.count, hasError: error != nil, dotSize: 14, spacing: 14)
                        .padding(.vertical, 4)
                }
                field
                #endif

                if let error {
                    OnboardingErrorBanner(message: error)
                        .frame(maxWidth: Self.width)
                }

                Button {
                    Task { await signIn() }
                } label: {
                    Group { if busy { ProgressView() } else { Text("Sign In") } }
                        .frame(maxWidth: Self.width)
                }
                .dsButton(.primary)
                .disabled(code.isEmpty || busy)

                #if !os(tvOS)
                Spacer()
                #endif
            }
            #if os(tvOS)
            // Full screen and centered; Menu goes back to the picker.
            .padding(.horizontal, DS.margin)
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            #else
            .padding(.top, 28)
            .padding(.horizontal, DS.margin)
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { dismiss() }
                        .foregroundStyle(DS.Color.primary)
                }
            }
            #endif
            .onboardingBackdrop()
            .onAppear { focused = true }
            .onChange(of: code) { _, newValue in
                if !newValue.isEmpty && error != nil { error = nil }
            }
        }
        .presentationDetents([.medium, .large])
        .preferredColorScheme(.dark)
    }

    #if os(tvOS)
    private static let width: CGFloat = 460
    private static let badge: CGFloat = 132
    private static let spacing: CGFloat = 28
    #else
    private static let width: CGFloat = 320
    private static let badge: CGFloat = 80
    private static let spacing: CGFloat = 20
    #endif

    private var field: some View {
        SecureField(viewer.owner ? "Owner code" : "PIN", text: $code)
            #if os(iOS)
            .keyboardType(viewer.owner ? .default : .numberPad)
            .multilineTextAlignment(viewer.owner ? .leading : .center)
            .font(viewer.owner ? DS.Font.body : .system(.title3, design: .monospaced, weight: .semibold))
            .foregroundStyle(DS.Color.primary)
            .padding(.horizontal, 16)
            .padding(.vertical, 14)
            .background(
                RoundedRectangle(cornerRadius: DS.radius, style: .continuous)
                    .fill(DS.Color.raised)
            )
            .overlay(
                RoundedRectangle(cornerRadius: DS.radius, style: .continuous)
                    .strokeBorder(
                        error != nil ? Color.red.opacity(0.65) : (focused ? Color.white.opacity(0.45) : DS.Color.hairline),
                        lineWidth: 1
                    )
            )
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

/// Clean dot indicators for PIN entry on both tvOS and iOS.
struct PinDots: View {
    let count: Int
    var hasError = false
    var dotSize: CGFloat = 20
    var spacing: CGFloat = 18

    var body: some View {
        HStack(spacing: spacing) {
            ForEach(0..<max(count, 4), id: \.self) { i in
                let filled = i < count
                Circle()
                    .fill(filled ? Color.white : DS.Color.raised)
                    .overlay(
                        Circle()
                            .strokeBorder(
                                hasError ? Color.red.opacity(0.75) : (filled ? Color.white : DS.Color.hairline),
                                lineWidth: 1.5
                            )
                    )
                    .frame(width: dotSize, height: dotSize)
                    .scaleEffect(filled ? 1.08 : 1)
                    .shadow(color: filled ? .white.opacity(0.35) : .clear, radius: 8)
            }
        }
        .animation(DS.Motion.focus, value: count)
        .frame(height: dotSize + 8)
        .accessibilityElement()
        .accessibilityLabel("\(count) digits")
    }
}

#if os(tvOS)
/// Digits picked with the remote, instead of the full-screen keyboard.
struct PinPad: View {
    @Binding var pin: String
    var hasError = false
    var maxLength = 8

    private let rows = [["1", "2", "3"], ["4", "5", "6"], ["7", "8", "9"]]

    var body: some View {
        VStack(spacing: 28) {
            PinDots(count: pin.count, hasError: hasError, dotSize: 22, spacing: 20)
            Grid(horizontalSpacing: 20, verticalSpacing: 18) {
                ForEach(rows, id: \.self) { row in
                    GridRow { ForEach(row, id: \.self) { key($0) } }
                }
                GridRow {
                    Button { pin = "" } label: { Image(systemName: "xmark") }
                        .buttonStyle(PinKeyButtonStyle(subtle: true))
                        .accessibilityLabel("Clear")
                        .disabled(pin.isEmpty)
                    key("0")
                    Button { pin = String(pin.dropLast()) } label: { Image(systemName: "delete.left") }
                        .buttonStyle(PinKeyButtonStyle(subtle: true))
                        .accessibilityLabel("Delete")
                        .disabled(pin.isEmpty)
                }
            }
        }
        .focusSection()
    }

    private func key(_ digit: String) -> some View {
        Button { if pin.count < maxLength { pin += digit } } label: { Text(digit) }
            .buttonStyle(PinKeyButtonStyle())
    }
}

/// Remote-friendly PIN key: glassy platter at rest, white lifted key on focus.
private struct PinKeyButtonStyle: ButtonStyle {
    var subtle = false

    func makeBody(configuration: Configuration) -> some View {
        KeyFace(configuration: configuration, subtle: subtle)
    }

    private struct KeyFace: View {
        let configuration: ButtonStyleConfiguration
        let subtle: Bool
        @Environment(\.isFocused) private var focused
        @Environment(\.isEnabled) private var enabled

        var body: some View {
            configuration.label
                .font(.system(.title2, design: .rounded, weight: .semibold).monospacedDigit())
                .frame(width: 116, height: 68)
                .foregroundStyle(focused ? Color.black : (subtle ? DS.Color.secondary : DS.Color.primary))
                .background(
                    RoundedRectangle(cornerRadius: 14, style: .continuous)
                        .fill(focused ? Color.white : (subtle ? Color.white.opacity(0.05) : DS.Color.raised))
                )
                .overlay(
                    RoundedRectangle(cornerRadius: 14, style: .continuous)
                        .strokeBorder(focused ? Color.white : DS.Color.hairline, lineWidth: 1)
                )
                .scaleEffect(focused ? DS.focusScale : (configuration.isPressed ? 0.95 : 1))
                .shadow(color: .black.opacity(focused ? 0.45 : 0), radius: 18, y: 10)
                .opacity(enabled ? 1 : 0.35)
                .animation(DS.Motion.focus, value: focused)
        }
    }
}
#endif

// MARK: Manage Viewers & Editor

#if os(tvOS)
let rowBadge: CGFloat = 60
#else
let rowBadge: CGFloat = 36
#endif

/// The owner's list of viewers.
struct ManageViewersView: View {
    @Environment(AppModel.self) private var model
    @State private var viewers: [Viewer] = []
    @State private var allLibraries: [Library] = []
    @State private var adding = false

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: DS.headerGap) {
                #if os(tvOS)
                // Toolbar buttons are hard to reach with the remote; this is a row like the rest.
                VStack(alignment: .leading, spacing: 4) {
                    NavigationLink {
                        ViewerEditor(viewer: nil) { Task { await load() } }
                    } label: {
                        HStack(spacing: 16) {
                            Image(systemName: "plus.circle.fill")
                                .frame(width: Self.iconWidth)
                                .opacity(0.85)
                            Text("Add Viewer")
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

                VStack(alignment: .leading, spacing: 4) {
                    ForEach(viewers) { v in
                        NavigationLink {
                            ViewerEditor(viewer: v) { Task { await load() } }
                        } label: {
                            HStack(spacing: 16) {
                                ViewerBadge(viewer: v, size: rowBadge, named: false)
                                VStack(alignment: .leading, spacing: 2) {
                                    Text(v.name)
                                        .font(DS.Font.cardTitle)
                                    Text(subtitle(for: v))
                                        .font(DS.Font.cardSubtitle)
                                        .opacity(0.6)
                                }
                                Spacer()
                                Image(systemName: "chevron.right").opacity(0.4)
                            }
                            .frame(maxWidth: .infinity, alignment: .leading)
                        }
                        .buttonStyle(RowButtonStyle())
                    }
                }
                .padding(.vertical, 6)
                .background(DS.Color.raised, in: RoundedRectangle(cornerRadius: DS.radius + 4, style: .continuous))
                .overlay(
                    RoundedRectangle(cornerRadius: DS.radius + 4, style: .continuous)
                        .strokeBorder(DS.Color.hairline, lineWidth: 1)
                )
                .tvFocusSection()

                Text("Viewers see only the folders you choose for them. Their progress is their own.")
                    .font(DS.Font.cardSubtitle)
                    .foregroundStyle(DS.Color.tertiary)
                    .padding(.horizontal, Self.rowInset)
            }
            .frame(maxWidth: 1000)
            .frame(maxWidth: .infinity)
            .pageMargins()
            .padding(.top, DS.headerGap)
            .padding(.bottom, DS.shelfGap)
        }
        .canvas()
        .miniPlayerClearance()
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

    #if os(tvOS)
    private static let rowInset: CGFloat = 24
    private static let iconWidth: CGFloat = 40
    #else
    private static let rowInset: CGFloat = 12
    private static let iconWidth: CGFloat = 24
    #endif

    private func subtitle(for viewer: Viewer) -> String {
        let prefix = viewer.owner ? "Owner" : (viewer.locked ? "PIN" : "No PIN")
        guard let libs = viewer.libraries else { return prefix }
        let summary: String
        if libs.isEmpty {
            summary = "No folders"
        } else if !allLibraries.isEmpty && Set(libs).isSuperset(of: allLibraries.map(\.name)) {
            summary = "All folders"
        } else {
            let ordered = allLibraries.isEmpty
                ? libs
                : allLibraries.map(\.name).filter { libs.contains($0) }
            let names = ordered.isEmpty ? libs : ordered
            summary = names.count <= 3 ? names.joined(separator: ", ") : "\(names.count) folders"
        }
        return "\(prefix) · \(summary)"
    }

    private func load() async {
        guard let api = model.api else { return }
        async let allLibsTask = try? api.allLibraries()
        async let viewersTask = try? api.viewers()
        if let libs = await allLibsTask {
            allLibraries = libs
        } else if allLibraries.isEmpty {
            allLibraries = model.libraries
        }
        guard let list = await viewersTask else { return }
        let detailed = await withTaskGroup(of: (Int, Viewer).self, returning: [Viewer].self) { group in
            for (idx, v) in list.enumerated() {
                group.addTask {
                    let full = (try? await api.viewer(v.id)) ?? v
                    return (idx, full)
                }
            }
            var result = list
            for await (idx, full) in group {
                result[idx] = full
            }
            return result
        }
        viewers = detailed
    }
}

/// Name, PIN/code and registered folders of a viewer (including the owner).
struct ViewerEditor: View {
    @Environment(AppModel.self) private var model
    @Environment(\.dismiss) private var dismiss
    let viewer: Viewer?
    let saved: () -> Void
    @State private var name = ""
    @State private var usePin = false
    @State private var pin = ""
    @State private var availableLibraries: [Library] = []
    @State private var libraries: Set<String> = []
    @State private var loaded = false
    @State private var busy = false
    @State private var error: String?
    @State private var confirmDelete = false

    private var isOwner: Bool { viewer?.owner == true }
    private var folderOptions: [Library] { availableLibraries.isEmpty ? model.libraries : availableLibraries }

    var body: some View {
        Form {
            Section("Name") {
                TextField("Name", text: $name)
            }
            #if !os(tvOS)
            .listRowBackground(DS.Color.raised)
            #endif

            if isOwner {
                Section {
                    SecureField("New code (leave empty to keep)", text: $pin)
                } header: {
                    Text("Owner code")
                } footer: {
                    Text("At least 6 characters.")
                }
                #if !os(tvOS)
                .listRowBackground(DS.Color.raised)
                #endif
            } else {
                Section {
                    Toggle("Require a PIN", isOn: $usePin)
                        .tint(DS.Color.accent)
                    if usePin {
                        SecureField(viewer?.locked == true ? "New PIN (leave empty to keep)" : "PIN, 4 to 8 digits", text: $pin)
                            #if os(iOS)
                            .keyboardType(.numberPad)
                            #endif
                    }
                } footer: {
                    Text("Without a PIN, anyone with the app can pick this viewer.")
                }
                #if !os(tvOS)
                .listRowBackground(DS.Color.raised)
                #endif
            }

            Section {
                ForEach(folderOptions) { lib in
                    Button {
                        if libraries.contains(lib.name) { libraries.remove(lib.name) } else { libraries.insert(lib.name) }
                    } label: {
                        HStack {
                            Label(lib.name, systemImage: "folder")
                                .foregroundStyle(Color.primary)
                            Spacer()
                            if libraries.contains(lib.name) {
                                Image(systemName: "checkmark")
                                    .fontWeight(.semibold)
                                    .foregroundStyle(DS.Color.accent)
                            }
                        }
                        .contentShape(Rectangle())
                    }
                    .accessibilityIdentifier("folder:\(lib.name)")
                }
            } header: {
                Text("Folders")
            } footer: {
                Text(isOwner
                    ? "Choose which folders appear in your library. You always keep owner access."
                    : "Everything in the ticked folders, and nothing else.")
            }
            #if !os(tvOS)
            .listRowBackground(DS.Color.raised)
            #endif

            if let error {
                Text(error).foregroundStyle(.red)
                    #if !os(tvOS)
                    .listRowBackground(DS.Color.raised)
                    #endif
            }

            #if os(tvOS)
            // In the form rather than the toolbar, where the remote reaches it; Menu cancels.
            Section {
                Button("Save") { Task { await save() } }
                    .disabled(busy || (viewer != nil && !loaded) || name.trimmingCharacters(in: .whitespaces).isEmpty)
            }
            #endif

            if let viewer, !viewer.owner {
                Section {
                    Button("Remove Viewer", role: .destructive) { confirmDelete = true }
                }
                #if !os(tvOS)
                .listRowBackground(DS.Color.raised)
                #endif
            }
        }
        #if !os(tvOS)
        .scrollContentBackground(.hidden)
        #endif
        .canvas()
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
                    .disabled(busy || (viewer != nil && !loaded) || name.trimmingCharacters(in: .whitespaces).isEmpty)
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
        if let viewer {
            name = viewer.name
            usePin = viewer.locked
            if let existing = viewer.libraries {
                libraries = Set(existing)
            }
        }
        if let api = model.api {
            async let libsTask = try? api.allLibraries()
            if let viewer {
                async let viewerTask = try? api.viewer(viewer.id)
                let (allLibs, full) = await (libsTask, viewerTask)
                availableLibraries = allLibs ?? model.libraries
                if let fullLibs = full?.libraries {
                    libraries = Set(fullLibs)
                } else if isOwner && libraries.isEmpty {
                    libraries = Set(availableLibraries.map(\.name))
                }
            } else {
                availableLibraries = (await libsTask) ?? model.libraries
            }
        } else {
            availableLibraries = model.libraries
        }
        loaded = true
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
        let ordered = folderOptions.map(\.name).filter(libraries.contains)
        let change = API.ViewerChange(name: name.trimmingCharacters(in: .whitespaces), pin: pinChange, libraries: ordered)
        busy = true
        defer { busy = false }
        do {
            if let viewer {
                let updated = try await api.updateViewer(viewer.id, change)
                if viewer.id == model.viewer?.id {
                    model.viewer = updated
                    await model.reloadLibraries()
                }
            } else {
                _ = try await api.createViewer(change)
            }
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

private extension View {
    /// Applies dark DS field chrome on iOS while keeping tvOS's native focusable field platter.
    @ViewBuilder func styledInput(focused: Bool) -> some View {
        #if os(iOS)
        self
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
                    .strokeBorder(focused ? Color.white.opacity(0.45) : DS.Color.hairline, lineWidth: 1)
            )
        #else
        self
        #endif
    }
}
