//! Albums, put together from tracks: grouped on album artist and album title.

use std::collections::HashMap;

use serde::Serialize;

use crate::db::Item;
use crate::probe::Quality;

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Album {
    pub library: String,
    pub album: String,
    pub album_artist: Option<String>,
    /// The item whose `/image` shows the cover.
    pub cover: i64,
    pub year: Option<i64>,
    pub release_date: Option<String>,
    pub genre: Option<String>,
    pub label: Option<String>,
    pub tracks: usize,
    /// Seconds.
    pub duration: f64,
    /// The best the album gets; `codec` is "mixed" when tracks differ.
    pub quality: Option<Quality>,
    /// In disc and track order.
    pub track_ids: Vec<i64>,
    /// The viewer marked it a favorite.
    pub favorite: bool,
}

/// Albums of the given tracks (other items are ignored), sorted by artist, year, title.
/// Tracks keep their order within an album.
pub fn group(items: impl IntoIterator<Item = Item>) -> Vec<Album> {
    let mut index: HashMap<(String, String, String), usize> = HashMap::new();
    let mut groups: Vec<Vec<Item>> = Vec::new();
    for it in items {
        let Some(album) = it.album.clone().filter(|_| it.kind == "track") else { continue };
        let key = (it.library.clone(), it.album_artist.clone().unwrap_or_default().to_lowercase(), album.to_lowercase());
        let i = *index.entry(key).or_insert_with(|| {
            groups.push(Vec::new());
            groups.len() - 1
        });
        groups[i].push(it);
    }
    let mut albums: Vec<Album> = groups.into_iter().map(summarize).collect();
    albums.sort_by_cached_key(|a| {
        (a.album_artist.clone().unwrap_or_default().to_lowercase(), a.year.unwrap_or(i64::MAX), a.album.to_lowercase())
    });
    albums
}

fn summarize(tracks: Vec<Item>) -> Album {
    let first = &tracks[0];
    let release_date = most_common(tracks.iter().map(|t| &t.release_date));
    let qualities: Vec<Quality> = tracks.iter().filter_map(|t| t.quality.clone()).collect();
    let quality = qualities.first().map(|q| Quality {
        codec: if qualities.iter().all(|o| o.codec == q.codec) { q.codec.clone() } else { "mixed".into() },
        lossless: qualities.iter().all(|o| o.lossless),
        sample_rate: qualities.iter().filter_map(|o| o.sample_rate).max(),
        bit_depth: qualities.iter().filter_map(|o| o.bit_depth).max(),
        bitrate: None,
        channels: qualities.iter().map(|o| o.channels).max().unwrap_or(2),
    });
    Album {
        library: first.library.clone(),
        album: first.album.clone().unwrap_or_default(),
        album_artist: first.album_artist.clone(),
        cover: tracks.iter().find(|t| t.info.has_cover).unwrap_or(first).id,
        year: release_date.as_ref().and_then(|d| d.get(..4)?.parse().ok()).or_else(|| tracks.iter().find_map(|t| t.year)),
        release_date,
        genre: most_common(tracks.iter().map(|t| &t.genre)),
        label: most_common(tracks.iter().map(|t| &t.label)),
        tracks: tracks.len(),
        duration: tracks.iter().map(|t| t.duration).sum(),
        quality,
        track_ids: tracks.iter().map(|t| t.id).collect(),
        favorite: false,
    }
}

/// Names compare as albums group: ignoring case.
pub fn same(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

impl Album {
    /// Whether an album favorite (library, album artist, album) names this album.
    pub fn is(&self, library: Option<&str>, album_artist: Option<&str>, album: &str) -> bool {
        library.is_none_or(|l| l == self.library)
            && same(album_artist.unwrap_or(""), self.album_artist.as_deref().unwrap_or(""))
            && same(album, &self.album)
    }
}

/// The value most tracks agree on; ties go to the earliest track.
fn most_common<'a>(values: impl Iterator<Item = &'a Option<String>>) -> Option<String> {
    let mut counts: Vec<(&String, usize)> = Vec::new();
    for v in values.flatten() {
        match counts.iter_mut().find(|(c, _)| *c == v) {
            Some((_, n)) => *n += 1,
            None => counts.push((v, 1)),
        }
    }
    let best = counts.iter().map(|(_, n)| *n).max()?;
    counts.into_iter().find(|(_, n)| *n == best).map(|(v, _)| v.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(id: i64, album: &str, album_artist: &str, artist: &str, quality: (&str, u32, u32)) -> Item {
        let (codec, rate, depth) = quality;
        Item {
            id, library: "Music".into(), kind: "track".into(), title: format!("T{id}"), duration: 100.0,
            album: Some(album.into()), album_artist: Some(album_artist.into()), artist: Some(artist.into()),
            quality: Some(Quality {
                codec: codec.into(), lossless: crate::probe::is_lossless(codec), sample_rate: Some(rate),
                bit_depth: crate::probe::is_lossless(codec).then_some(depth), bitrate: Some(1000), channels: 2,
            }),
            ..Default::default()
        }
    }

    #[test]
    fn groups_tracks_by_album_artist_and_album() {
        let mut a1 = track(1, "RAM", "Daft Punk", "Daft Punk", ("flac", 44100, 16));
        a1.release_date = Some("2013-05-17".into());
        a1.genre = Some("Electronic".into());
        let mut a2 = track(2, "RAM", "Daft Punk", "Daft Punk feat. Pharrell Williams", ("flac", 96000, 24));
        a2.genre = Some("Disco".into());
        a2.info.has_cover = true;
        let mut a3 = track(3, "ram", "daft punk", "Daft Punk", ("flac", 44100, 16));
        a3.genre = Some("Disco".into());
        let comp = track(4, "Jazz Hits", "Various Artists", "Nina Simone", ("mp3", 44100, 0));
        let comp2 = track(5, "Jazz Hits", "Various Artists", "Miles Davis", ("aac", 48000, 0));
        let other = track(6, "RAM", "Someone Else", "Someone Else", ("flac", 44100, 16));
        let film = Item { id: 7, kind: "movie".into(), album: Some("RAM".into()), ..Default::default() };

        let albums = group([a1, a2, comp, a3, comp2, other, film]);
        assert_eq!(albums.iter().map(|a| (a.album_artist.as_deref().unwrap(), a.tracks)).collect::<Vec<_>>(),
                   [("Daft Punk", 3), ("Someone Else", 1), ("Various Artists", 2)]);

        let ram = &albums[0];
        assert_eq!((ram.album.as_str(), ram.cover, ram.track_ids.clone()), ("RAM", 2, vec![1, 2, 3]));
        assert_eq!((ram.release_date.as_deref(), ram.year, ram.genre.as_deref()), (Some("2013-05-17"), Some(2013), Some("Disco")));
        assert_eq!(ram.duration, 300.0);
        let q = ram.quality.as_ref().unwrap();
        assert_eq!((q.codec.as_str(), q.lossless, q.sample_rate, q.bit_depth), ("flac", true, Some(96000), Some(24)));

        let jazz = &albums[2];
        assert_eq!(jazz.cover, 4, "no embedded art: the first track");
        let q = jazz.quality.as_ref().unwrap();
        assert_eq!((q.codec.as_str(), q.lossless, q.bit_depth), ("mixed", false, None));
    }
}
