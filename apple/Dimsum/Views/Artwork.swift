import SwiftUI

/// The server's picture for an item, or a quiet placeholder.
struct Artwork: View {
    let url: URL
    var aspect: CGFloat = 16 / 9
    var symbol = "film"

    var body: some View {
        Color.secondary.opacity(0.15)
            .aspectRatio(aspect, contentMode: .fit)
            .overlay {
                AsyncImage(url: url) { phase in
                    if let image = phase.image {
                        image.resizable().scaledToFill()
                    } else {
                        Image(systemName: symbol).font(.largeTitle).foregroundStyle(.secondary)
                    }
                }
            }
            .clipShape(RoundedRectangle(cornerRadius: 12))
    }
}
