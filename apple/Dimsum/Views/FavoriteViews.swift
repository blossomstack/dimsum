import SwiftUI

/// A heart that marks or unmarks a favorite, filled when it is one.
struct FavoriteButton: View {
    @Environment(AppModel.self) private var model
    let favorite: Favorite
    /// The film or track, so Favorites lists can show it at once.
    var item: Item?
    /// The picture standing for a show.
    var cover: Int?
    /// With words, as a row; otherwise just the heart.
    var labelled = false

    var body: some View {
        let on = model.favorites.contains(favorite)
        Button {
            model.toggleFavorite(favorite, item: item, cover: cover)
        } label: {
            if labelled {
                Label(on ? "Remove from Favorites" : "Add to Favorites", systemImage: on ? "heart.fill" : "heart")
            } else {
                Image(systemName: on ? "heart.fill" : "heart")
                    .foregroundStyle(on ? AnyShapeStyle(.pink) : AnyShapeStyle(.primary))
                    .accessibilityLabel(on ? "Remove from Favorites" : "Add to Favorites")
            }
        }
        .sensoryFeedbackIfAvailable(on)
    }
}

/// The small filled heart beside a favorite in a list.
struct FavoriteMark: View {
    @Environment(AppModel.self) private var model
    let favorite: Favorite

    var body: some View {
        if model.favorites.contains(favorite) {
            Image(systemName: "heart.fill")
                .font(.caption)
                .foregroundStyle(.pink)
                .accessibilityLabel("Favorite")
        }
    }
}

extension View {
    /// Long-press (and, in iPhone lists, swipe) to favorite a track.
    func trackActions(_ track: Item, swipe: Bool = false) -> some View {
        modifier(TrackActions(track: track, swipe: swipe))
    }

    @ViewBuilder fileprivate func sensoryFeedbackIfAvailable(_ trigger: Bool) -> some View {
        #if os(iOS)
        sensoryFeedback(.selection, trigger: trigger)
        #else
        self
        #endif
    }
}

private struct TrackActions: ViewModifier {
    @Environment(AppModel.self) private var model
    let track: Item
    let swipe: Bool

    func body(content: Content) -> some View {
        let on = model.favorites.contains(track.favorite)
        let toggle = Button {
            model.toggleFavorite(track.favorite, item: track)
        } label: {
            Label(on ? "Remove from Favorites" : "Add to Favorites", systemImage: on ? "heart.slash" : "heart")
        }
        #if os(iOS)
        if swipe {
            content
                .contextMenu { toggle }
                .swipeActions(edge: .leading) { toggle.tint(.pink) }
        } else {
            content.contextMenu { toggle }
        }
        #else
        content.contextMenu { toggle }
        #endif
    }
}
