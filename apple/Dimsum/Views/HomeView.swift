import SwiftUI

struct ShowRef: Hashable {
    let library: String
    let name: String
}

extension View {
    /// Where films, episodes and shows lead, for any stack showing them.
    func videoDestinations() -> some View {
        navigationDestination(for: Item.self) { ItemDetailView(item: $0) }
            .navigationDestination(for: ShowRef.self) { ShowView(show: $0) }
    }

    /// A root page's title: the navigation bar's large title on iPhone; on TV the page draws
    /// its own, left-aligned on the grid (tvOS centers and greys a navigation title).
    @ViewBuilder func pageTitle(_ title: String) -> some View {
        #if os(tvOS)
        self
        #else
        navigationTitle(title)
        #endif
    }
}

/// A root page's own title on TV.
struct TVPageTitle: View {
    let title: String

    var body: some View {
        #if os(tvOS)
        Text(title).font(DS.Font.pageTitle).foregroundStyle(DS.Color.primary)
            .frame(maxWidth: .infinity, alignment: .leading)
            .pageMargins()
            .padding(.top, 10)
            .accessibilityAddTraits(.isHeader)
        #endif
    }
}

/// How a library item reads on a card.
extension Item {
    /// "S1 E2"; nil for films.
    var episodeCode: String? {
        guard kind == "episode", let s = season, let e = episode else { return nil }
        return "S\(s) E\(e)"
    }

    /// "2:53 left", "Watched" or the running time.
    var timeText: String {
        if watched { return "Watched" }
        if position > 0 { return "\(Item.length(duration - position)) left" }
        return Item.length(duration)
    }
}

// MARK: Home

/// Home: a hero for what to watch now, then Up Next, Recently Added, Shows and Movies.
struct HomeView: View {
    @Environment(AppModel.self) private var model
    @State private var resume: [Item] = []
    @State private var loaded = false
    @State private var playing: PlayRequest?
    @State private var path = NavigationPath()
    /// Down from the tab bar lands on Resume or Play, not on whichever hero button is nearest.
    @FocusState private var playFocused: Bool
    @Namespace private var heroScope

    var body: some View {
        NavigationStack(path: $path) {
            ScrollView {
                VStack(alignment: .leading, spacing: DS.shelfGap) {
                    let hasContent = !resume.isEmpty || !(model.recent ?? []).isEmpty || !(model.videos?.isEmpty ?? true)
                    let isReady = model.videos != nil || model.recent != nil || !resume.isEmpty
                    if isReady {
                        if !hasContent && loaded && model.videos != nil {
                            TVPageTitle(title: "Home")
                            EmptyState(title: "No videos yet", message: "Add a folder of films or shows on the server, then Look for New Files.")
                        } else {
                            hero
                            upNext
                            if let videos = model.videos { favoritesShelf(videos) }
                            recentlyAddedShelf
                            if let videos = model.videos { catalogShelves(videos) }
                        }
                    } else {
                        TVPageTitle(title: "Home")
                        LoadingShelves(rows: 3)
                    }
                }
                .padding(.bottom, DS.shelfGap)
            }
            .ignoresSafeArea(edges: [.top, .horizontal])
            .canvas()
            .miniPlayerClearance()
            .defaultFocus($playFocused, true, priority: .userInitiated)
            .onChange(of: model.homeFocusTrigger) { _, _ in playFocused = true }
            #if os(iOS)
            .toolbar(.hidden, for: .navigationBar)
            .overlay(alignment: .topTrailing) {
                ProfileAvatarButton(size: 34)
                    .shadow(color: .black.opacity(0.45), radius: 8, y: 2)
                    .padding(.trailing, DS.margin)
                    .padding(.top, 8)
            }
            #endif
            .videoDestinations()
            .modifier(VideoLauncher(request: $playing))
            .task(id: model.progressVersion) { await load() }
            #if !os(tvOS)
            .refreshable { await load() }
            #endif
        }
    }

    /// What to watch now: the latest thing in progress, else the newest film or show.
    @ViewBuilder private var hero: some View {
        if let item = resume.first {
            HeroHeader(prominent: true, backdrop: model.still(item), eyebrow: "Continue Watching", title: item.show ?? item.title,
                       meta: [item.episodeCode.map { "\($0) · \(item.title)" }, item.year.map(String.init), Item.length(item.duration)].compactMap { $0 },
                       progress: item.progress.map { ($0, item.timeText) }, focusScope: heroScope) {
                Button { play(item, resume: true) } label: { Label("Resume", systemImage: "play.fill") }
                    .dsButton(.primary)
                    .focused($playFocused)
                    .heroDefaultFocus(in: heroScope)
                NavigationLink(value: item) { Label("Details", systemImage: "info.circle") }
                    .dsButton(.secondary)
            }
        } else if let entry = model.recent?.first {
            switch entry {
            case .movie(let film):
                HeroHeader(prominent: true, backdrop: model.still(film), eyebrow: "New in \(film.library)", title: film.title,
                           meta: [film.year.map(String.init), Item.length(film.duration)].compactMap { $0 }, focusScope: heroScope) {
                    Button { play(film, resume: false) } label: { Label("Play", systemImage: "play.fill") }
                        .dsButton(.primary)
                        .focused($playFocused)
                        .heroDefaultFocus(in: heroScope)
                    NavigationLink(value: film) { Label("Details", systemImage: "info.circle") }
                        .dsButton(.secondary)
                }
            case .show(let show):
                if let loadedShow = model.videos?.show(show.ref) {
                    HeroHeader(prominent: true, backdrop: model.still(loadedShow.upNext ?? loadedShow.episodes[0]), eyebrow: "New Episodes", title: loadedShow.name,
                               meta: [loadedShow.summary], focusScope: heroScope) {
                        if let next = loadedShow.upNext {
                            Button { playing = PlayRequest(item: next, start: next.position, following: loadedShow.after(next)) } label: {
                                Label("Play \(next.episodeCode ?? "")", systemImage: "play.fill")
                            }
                            .dsButton(.primary)
                            .focused($playFocused)
                            .heroDefaultFocus(in: heroScope)
                        }
                        NavigationLink(value: loadedShow.ref) { Label("Episodes", systemImage: "list.bullet") }
                            .dsButton(.secondary)
                    }
                } else {
                    HeroHeader(prominent: true, backdrop: model.still(show.latest), eyebrow: "New Episodes", title: show.name,
                               meta: [show.summary], focusScope: heroScope) {
                        NavigationLink(value: show.ref) { Label("Episodes", systemImage: "list.bullet") }
                            .dsButton(.primary)
                            .focused($playFocused)
                            .heroDefaultFocus(in: heroScope)
                    }
                }
            }
        } else if let entry = model.videos?.recentlyAdded.first {
            switch entry {
            case .film(let film):
                HeroHeader(prominent: true, backdrop: model.still(film), eyebrow: "New in \(film.library)", title: film.title,
                           meta: [film.year.map(String.init), Item.length(film.duration)].compactMap { $0 }, focusScope: heroScope) {
                    Button { play(film, resume: false) } label: { Label("Play", systemImage: "play.fill") }
                        .dsButton(.primary)
                    .focused($playFocused)
                    .heroDefaultFocus(in: heroScope)
                    NavigationLink(value: film) { Label("Details", systemImage: "info.circle") }
                        .dsButton(.secondary)
                }
            case .show(let show):
                HeroHeader(prominent: true, backdrop: model.still(show.upNext ?? show.episodes[0]), eyebrow: "New Episodes", title: show.name,
                           meta: [show.summary], focusScope: heroScope) {
                    if let next = show.upNext {
                        Button { playing = PlayRequest(item: next, start: next.position, following: show.after(next)) } label: {
                            Label("Play \(next.episodeCode ?? "")", systemImage: "play.fill")
                        }
                        .dsButton(.primary)
                    .focused($playFocused)
                    .heroDefaultFocus(in: heroScope)
                    }
                    NavigationLink(value: show.ref) { Label("Episodes", systemImage: "list.bullet") }
                        .dsButton(.secondary)
                }
            }
        }
    }

    @ViewBuilder private var upNext: some View {
        if resume.count > 1 || (resume.count == 1 && (model.videos?.isEmpty == false || model.recent?.isEmpty == false)) {
            Shelf(title: "Up Next") {
                ForEach(resume) { item in
                    Button { play(item, resume: true) } label: {
                        LandscapeCard(url: model.still(item), eyebrow: item.episodeCode, title: item.show ?? item.title,
                                      subtitle: item.kind == "episode" ? "\(item.title) · \(item.timeText)" : item.timeText,
                                      progress: item.progress, width: DS.wideLandscape)
                    }
                    .lockupButton()
                    .contextMenu { menu(for: item) }
                }
            }
        }
    }

    /// Favorite films and shows, newest first.
    @ViewBuilder private func favoritesShelf(_ videos: VideoCatalog) -> some View {
        let favorites = model.favorites
        let entries = (videos.films.map(VideoCatalog.Entry.film) + videos.shows.map(VideoCatalog.Entry.show))
            .compactMap { e -> (VideoCatalog.Entry, Int)? in favorites.rank(e.favorite).map { (e, $0) } }
            .sorted { $0.1 < $1.1 }
            .map(\.0)
        if !entries.isEmpty {
            Shelf(title: "Favorites") { ForEach(entries) { EntryCard(entry: $0) } }
        }
    }

    @ViewBuilder private var recentlyAddedShelf: some View {
        if let recent = model.recent {
            let items = Array(recent.prefix(12))
            if items.count > 1 {
                Shelf(title: "Recently Added") { ForEach(items) { RecentEntryCard(entry: $0) } }
            }
        } else if let videos = model.videos {
            let recent = Array(videos.recentlyAdded.prefix(12))
            if recent.count > 1 {
                Shelf(title: "Recently Added") { ForEach(recent) { EntryCard(entry: $0) } }
            }
        }
    }

    @ViewBuilder private func catalogShelves(_ videos: VideoCatalog) -> some View {
        if !videos.shows.isEmpty {
            Shelf(title: "Shows") { ForEach(videos.shows) { EntryCard(entry: .show($0)) } }
        }
        if !videos.films.isEmpty {
            Shelf(title: "Movies") { ForEach(videos.films) { EntryCard(entry: .film($0)) } }
        }
    }

    @ViewBuilder private func menu(for item: Item) -> some View {
        Button { path.append(item) } label: { Label("Details", systemImage: "info.circle") }
        Button { play(item, resume: false) } label: { Label("Play from Beginning", systemImage: "arrow.counterclockwise") }
        if item.kind == "episode", let show = item.show {
            Button { path.append(ShowRef(library: item.library, name: show)) } label: { Label("Go to Show", systemImage: "tv") }
        }
        Button { Task { await setWatched(item) } } label: { Label("Mark as Watched", systemImage: "checkmark.circle") }
    }

    private func play(_ item: Item, resume: Bool) {
        let show = item.show.flatMap { model.videos?.show(ShowRef(library: item.library, name: $0)) }
        playing = PlayRequest(item: item, start: resume ? item.position : 0, following: show?.after(item) ?? [])
    }

    private func setWatched(_ item: Item) async {
        guard let api = model.api else { return }
        _ = try? await api.setWatched(item, true)
        model.progressVersion += 1
    }

    private func load() async {
        guard let api = model.api else { return }
        async let cont = try? api.continueWatching()
        async let recentTask: Void = model.loadRecent(limit: 20)
        async let favTask: Void = model.loadFavorites()
        async let videosTask: Void = model.loadVideos()
        if let c = await cont { resume = c }
        await recentTask
        loaded = true
        await favTask
        await videosTask
    }
}

/// A film or show from `/api/recent` as a 16:9 lockup that opens its page.
struct RecentEntryCard: View {
    @Environment(AppModel.self) private var model
    let entry: RecentEntry
    var width: CGFloat? = DS.landscape

    var body: some View {
        switch entry {
        case .movie(let film):
            EntryCard(entry: .film(film), width: width)
        case .show(let show):
            let loaded = model.videos?.show(show.ref)
            NavigationLink(value: show.ref) {
                LandscapeCard(url: model.image(show.cover), title: show.name,
                              subtitle: loaded.map { $0.unwatched == 0 ? "All watched" : $0.summary } ?? show.summary,
                              watched: loaded?.unwatched == 0, width: width, symbol: "tv")
            }
            .lockupButton()
        }
    }
}

/// A film or show as a 16:9 lockup that opens its page.
struct EntryCard: View {
    @Environment(AppModel.self) private var model
    let entry: VideoCatalog.Entry
    var width: CGFloat? = DS.landscape

    var body: some View {
        switch entry {
        case .film(let film):
            NavigationLink(value: film) {
                LandscapeCard(url: model.image(film), title: film.title,
                              subtitle: [film.year.map(String.init), film.position > 0 ? film.timeText : nil].compactMap { $0 }.joined(separator: " · "),
                              progress: film.progress, watched: film.watched, width: width)
            }
            .lockupButton()
            .accessibilityIdentifier("film:\(film.title)")
        case .show(let show):
            NavigationLink(value: show.ref) {
                LandscapeCard(url: model.image(show.episodes[0]), title: show.name,
                              subtitle: show.unwatched == 0 ? "All watched" : show.summary,
                              watched: show.unwatched == 0, width: width, symbol: "tv")
            }
            .lockupButton()
        }
    }
}

// MARK: Movies & Shows

/// Every show and film across the viewer's folders, by kind, A to Z.
struct BrowseView: View {
    @Environment(AppModel.self) private var model
    @State private var filter = Filter.all

    enum Filter: String, CaseIterable { case all = "All", shows = "Shows", movies = "Movies" }

    var body: some View {
        NavigationStack {
            ScrollView {
                VStack(alignment: .leading, spacing: DS.shelfGap * 0.6) {
                    TVPageTitle(title: "Movies & Shows")
                    if let videos = model.videos {
                        filters.pageMargins()
                        if videos.isEmpty {
                            EmptyState(title: "No videos yet", message: "Add a folder of films or shows on the server.")
                        }
                        if filter != .movies && !videos.shows.isEmpty {
                            SectionHeader(title: "Shows", subtitle: count(videos.shows.count, "show")).pageMargins()
                            CardGrid(items: videos.shows, width: DS.landscape) { show in
                                EntryCard(entry: .show(show), width: gridWidth)
                            }
                        }
                        if filter != .shows && !videos.films.isEmpty {
                            SectionHeader(title: "Movies", subtitle: count(videos.films.count, "video")).pageMargins()
                            CardGrid(items: videos.films, width: DS.landscape) { film in
                                EntryCard(entry: .film(film), width: gridWidth)
                            }
                        }
                        if model.hasMoreVideos {
                            HStack {
                                Spacer()
                                if model.isLoadingMoreVideos {
                                    ProgressView().tint(.white)
                                } else {
                                    Button("Load More") { Task { await model.loadMoreVideos() } }
                                        .dsButton(.secondary)
                                }
                                Spacer()
                            }
                            .padding(.top, DS.headerGap)
                            .onAppear { Task { await model.loadMoreVideos() } }
                        }
                    } else {
                        LoadingShelves(rows: 2)
                    }
                }
                .padding(.vertical, DS.headerGap)
            }
            .canvas()
            .miniPlayerClearance()
            .pageTitle("Movies & Shows")
            .profileToolbarButton()
            .videoDestinations()
            .task(id: model.progressVersion) { await model.loadVideos() }
            #if !os(tvOS)
            .refreshable { await model.loadVideos() }
            #endif
        }
    }

    private var filters: some View {
        HStack(spacing: 16) {
            ForEach(Filter.allCases, id: \.self) { f in
                Button(f.rawValue) { filter = f }
                    .buttonStyle(PillButtonStyle(selected: filter == f))
            }
        }
        .wideFocusRow()
    }

    #if os(tvOS)
    private let gridWidth: CGFloat? = DS.landscape
    #else
    private let gridWidth: CGFloat? = nil
    #endif

    private func count(_ n: Int, _ noun: String) -> String { "\(n) \(noun)\(n == 1 ? "" : "s")" }
}

/// Filter and season pills: white when focused, a soft platter when selected, text otherwise.
struct PillButtonStyle: ButtonStyle {
    let selected: Bool

    func makeBody(configuration: Configuration) -> some View {
        Pill(configuration: configuration, selected: selected)
    }

    private struct Pill: View {
        let configuration: ButtonStyleConfiguration
        let selected: Bool
        @Environment(\.isFocused) private var focused

        var body: some View {
            configuration.label
                .font(.system(.callout, weight: .semibold))
                .padding(.horizontal, pad * 1.6)
                .padding(.vertical, pad * 0.7)
                .foregroundStyle(focused ? Color.black : (selected ? Color.white : DS.Color.secondary))
                .background(Capsule().fill(focused ? Color.white : (selected ? Color.white.opacity(0.18) : Color.clear)))
                .scaleEffect(focused ? 1.06 : 1)
                .shadow(color: .black.opacity(focused ? 0.3 : 0), radius: 10, y: 6)
                .animation(DS.Motion.focus, value: focused)
                .accessibilityAddTraits(selected ? .isSelected : [])
        }

        #if os(tvOS)
        private let pad: CGFloat = 16
        #else
        private let pad: CGFloat = 8
        #endif
    }
}

// MARK: Show

/// A show: backdrop and Play Next, season tabs, then that season's episodes as a row of frames.
/// Selecting an episode plays it; its menu (long press) opens its page.
struct ShowView: View {
    @Environment(AppModel.self) private var model
    let show: ShowRef
    @State private var season: Int??
    @State private var playing: PlayRequest?
    @State private var detail: Item?
    @State private var fetched: Show?

    var body: some View {
        let data = model.videos?.show(show) ?? fetched
        ScrollView {
            if let data {
                VStack(alignment: .leading, spacing: DS.shelfGap * 0.6) {
                    header(data)
                    seasonTabs(data)
                    episodes(data)
                }
                .padding(.bottom, DS.shelfGap)
            } else {
                LoadingShelves(rows: 1).padding(.top, 200)
            }
        }
        .ignoresSafeArea(edges: [.top, .horizontal])
        .canvas()
        .miniPlayerClearance()
        #if os(iOS)
        .navigationBarTitleDisplayMode(.inline)
        .toolbarBackground(.hidden, for: .navigationBar)
        #endif
        .hidesTabBarOnTV()
        .navigationDestination(item: $detail) { ItemDetailView(item: $0) }
        .modifier(VideoLauncher(request: $playing))
        .task(id: model.progressVersion) {
            await model.loadVideos()
            if model.videos?.show(show) == nil {
                fetched = await model.loadShow(show)
            }
        }
    }

    private func header(_ data: Show) -> some View {
        let next = data.upNext
        let art = next ?? data.episodes[0]
        let watched = data.episodes.filter(\.watched).count
        return HeroHeader(backdrop: model.still(art), eyebrow: data.ref.library, title: data.name,
                          meta: [data.summary, watched > 0 ? "\(watched) of \(data.episodes.count) watched" : nil].compactMap { $0 },
                          height: heroHeight) {
            if let next {
                Button { play(next, in: data) } label: {
                    Label("\(next.position > 0 ? "Resume" : "Play") \(next.episodeCode ?? next.title)", systemImage: "play.fill")
                }
                .dsButton(.primary)
            }
            FavoriteButton(favorite: data.ref.favorite, cover: data.episodes[0].id).dsButton(.icon)
        }
    }

    @ViewBuilder private func seasonTabs(_ data: Show) -> some View {
        let seasons = data.seasons
        if seasons.count > 1 {
            HStack(spacing: 16) {
                ForEach(seasons, id: \.self) { s in
                    Button(s.map { "Season \($0)" } ?? "Specials") { season = .some(s) }
                        .buttonStyle(PillButtonStyle(selected: current(data) == s))
                }
            }
            .pageMargins()
            .wideFocusRow()
        }
    }

    private func current(_ data: Show) -> Int? {
        if let season { return season }
        return (data.upNext ?? data.episodes[0]).season
    }

    private func episodes(_ data: Show) -> some View {
        let shown = data.episodes.filter { $0.season == current(data) }
        return ScrollView(.horizontal, showsIndicators: false) {
            LazyHStack(alignment: .top, spacing: DS.gutter) {
                ForEach(shown) { ep in
                    Button { play(ep, in: data) } label: {
                        LandscapeCard(url: model.still(ep), eyebrow: ep.episode.map { "Episode \($0)" }, title: ep.title,
                                      subtitle: ep.timeText, progress: ep.progress, watched: ep.watched,
                                      width: DS.landscape, artTitle: ep.title)
                    }
                    .lockupButton()
                    .contextMenu {
                        Button { detail = ep } label: { Label("Details", systemImage: "info.circle") }
                        Button { Task { await toggle(ep) } } label: {
                            Label(ep.watched ? "Mark as Unwatched" : "Mark as Watched", systemImage: "checkmark.circle")
                        }
                    }
                }
            }
            .pageMargins()
        }
        .scrollClipDisabled()
        .tvFocusSection()
    }

    private func play(_ ep: Item, in data: Show) {
        playing = PlayRequest(item: ep, start: ep.watched ? 0 : ep.position, following: data.after(ep))
    }

    private func toggle(_ ep: Item) async {
        guard let api = model.api else { return }
        _ = try? await api.setWatched(ep, !ep.watched)
        model.progressVersion += 1
    }

    #if os(tvOS)
    private let heroHeight: CGFloat = 720
    #else
    private let heroHeight: CGFloat = 420
    #endif
}
