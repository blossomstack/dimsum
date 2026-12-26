import AVKit
import SwiftUI

struct VideoTarget: Identifiable {
    let item: Item
    let url: URL
    var id: Int { item.id }
}

/// Apple's own player: HDR and Dolby Vision, Atmos, the Siri Remote and Picture in Picture.
struct VideoPlayerView: UIViewControllerRepresentable {
    let target: VideoTarget

    func makeUIViewController(context: Context) -> AVPlayerViewController {
        try? AVAudioSession.sharedInstance().setCategory(.playback, mode: .moviePlayback)
        let item = AVPlayerItem(url: target.url)
        let title = AVMutableMetadataItem()
        title.identifier = .commonIdentifierTitle
        title.value = target.item.title as NSString
        item.externalMetadata = [title]
        let player = AVPlayer(playerItem: item)
        let vc = AVPlayerViewController()
        vc.player = player
        #if os(tvOS)
        vc.appliesPreferredDisplayCriteriaAutomatically = true
        #endif
        player.play()
        return vc
    }

    func updateUIViewController(_ vc: AVPlayerViewController, context: Context) {}

    static func dismantleUIViewController(_ vc: AVPlayerViewController, coordinator: ()) {
        vc.player?.pause()
    }
}
