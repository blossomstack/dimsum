//! Walks each library folder and keeps the catalog in step with the disk.

use std::path::Path;
use std::time::UNIX_EPOCH;

use anyhow::Result;
use walkdir::WalkDir;

use crate::config::Library;
use crate::db::{Db, Item};
use crate::names;
use crate::probe::{self, MediaInfo};

const VIDEO_EXT: &[&str] = &["mkv", "mp4", "m4v", "mov", "avi", "ts", "m2ts", "webm", "wmv", "mpg", "mpeg"];
const AUDIO_EXT: &[&str] = &["flac", "mp3", "m4a", "aac", "alac", "ogg", "opus", "wav", "aiff", "aif", "wma"];

#[derive(Debug, Default, PartialEq)]
pub struct Summary {
    pub added_or_changed: usize,
    pub removed: usize,
    pub failed: usize,
}

/// Walks a library folder and keeps the catalog in step with the disk.
///
/// How `added` is chosen for a file not yet in the catalog:
/// - On a folder's first scan (nothing catalogued for it yet), use the file's
///   mtime clamped to now, so an existing archive isn't all "added today".
/// - On later scans, use the scan time (`unixepoch()` in `Db::upsert`), so a
///   newly added file appears at the top of Recently Added even with an old mtime.
///
/// Rescans of an already catalogued path always keep its original `added`.
pub async fn scan(db: &Db, ffprobe: &str, lib: &Library) -> Result<Summary> {
    let mut known = db.stamps(&lib.name)?;
    let initial = known.is_empty();
    let now = std::time::SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64);
    let mut summary = Summary::default();

    let files: Vec<_> = WalkDir::new(&lib.path)
        .follow_links(true)
        .into_iter()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().is_file())
        .filter(|e| !e.file_name().to_string_lossy().starts_with('.'))
        .filter(|e| {
            e.path().extension().and_then(|x| x.to_str())
                .is_some_and(|x| kind_of_extension(x).is_some())
        })
        .collect();

    for entry in files {
        let path = entry.path();
        let key = path.to_string_lossy().into_owned();
        let Ok(meta) = entry.metadata() else { continue };
        let mtime = meta.modified().ok()
            .and_then(|m| m.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_secs() as i64);
        let size = meta.len() as i64;
        if known.remove(&key) == Some((mtime, size)) {
            continue;
        }
        match probe::probe(ffprobe, path).await {
            Ok(info) => {
                let mut item = describe(lib, path, info);
                item.mtime = mtime;
                item.size = size;
                if initial && mtime > 0 {
                    item.added = mtime.min(now);
                }
                db.upsert(&item)?;
                summary.added_or_changed += 1;
            }
            Err(e) => {
                tracing::warn!(path = %path.display(), "skipping: {e:#}");
                summary.failed += 1;
            }
        }
    }

    let gone: Vec<String> = known.into_keys().collect();
    summary.removed = gone.len();
    db.remove_paths(&gone)?;
    Ok(summary)
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Media {
    Video,
    Audio,
}

fn kind_of_extension(ext: &str) -> Option<Media> {
    let ext = ext.to_lowercase();
    if VIDEO_EXT.contains(&ext.as_str()) {
        Some(Media::Video)
    } else if AUDIO_EXT.contains(&ext.as_str()) {
        Some(Media::Audio)
    } else {
        None
    }
}

/// Catalog fields for one file: tags first, then the file and folder names.
/// Any folder can hold anything: audio is a track, a video named like `S01E02`
/// is an episode, any other video a film.
pub fn describe(lib: &Library, path: &Path, info: MediaInfo) -> Item {
    let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let tag = |k: &str| info.tags.get(k).map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
    let number = |k: &str| tag(k).and_then(|v| v.split('/').next()?.trim().parse::<i64>().ok());
    let rel = path.strip_prefix(&lib.path).unwrap_or(path);
    let dirs: Vec<String> = rel.parent().map(|p| p.iter().map(|c| c.to_string_lossy().into_owned()).collect()).unwrap_or_default();

    let mut item = Item {
        library: lib.name.clone(),
        path: path.to_string_lossy().into_owned(),
        duration: info.duration,
        ..Default::default()
    };
    let audio = path.extension().and_then(|x| x.to_str()).and_then(kind_of_extension) == Some(Media::Audio)
        || (info.video.is_none() && !info.audio.is_empty());
    if audio {
        let any = |keys: &[&str]| keys.iter().find_map(|k| tag(k));
        let folder_artist = dirs.iter().rev().nth(1).cloned();
        let compilation = tag("compilation").is_some_and(|c| matches!(c.to_lowercase().as_str(), "1" | "true" | "yes"));
        let album_artist = any(&["album_artist", "albumartist", "album artist"]);
        item.kind = "track".into();
        item.title = tag("title").unwrap_or_else(|| stem.clone());
        item.artist = tag("artist").or_else(|| album_artist.clone()).or_else(|| folder_artist.clone());
        item.album_artist = album_artist
            .or_else(|| compilation.then(|| VARIOUS.to_string()))
            .or_else(|| tag("artist").map(|a| primary_artist(&a)))
            .or(folder_artist);
        item.album = tag("album").or_else(|| dirs.last().cloned());
        item.track = number("track");
        item.disc = number("disc");
        item.release_date = release_date(tag);
        item.year = item.release_date.as_ref().and_then(|d| d[..4].parse().ok());
        item.genre = tag("genre");
        item.label = any(&["label", "publisher", "organization", "tpub"]);
        item.composer = any(&["composer", "tcom"]);
        item.quality = info.quality();
    } else if let Some((s, e, title, show)) = names::episode(&stem) {
        item.kind = "episode".into();
        item.season = Some(s);
        item.episode = Some(e);
        item.title = if title.is_empty() { format!("Episode {e}") } else { title };
        // "Show.Name.S01E02" names the show; a bare "S01E02" leaves it to the folders.
        item.show = Some(show.filter(|s| !s.is_empty()).or_else(|| show_folder(&dirs)).unwrap_or_else(|| "Unknown show".into()));
    } else {
        let (title, year) = names::movie(&stem);
        item.kind = "movie".into();
        item.title = tag("title").unwrap_or(title);
        item.year = year.or_else(|| release_date(tag).and_then(|d| d[..4].parse().ok()));
    }
    item.info = info;
    item
}

/// Album artist of a compilation without one in its tags.
pub const VARIOUS: &str = "Various Artists";

/// Tags that may hold a release date as ffprobe names them across formats
/// (Vorbis comments, ID3v2.3/2.4 frames, MP4 atoms), the release's own first.
const DATE_TAGS: &[&str] = &[
    "date", "tdrc", "tdrl", "tyer", "year", "release_date", "releasedate",
    "originaldate", "original_date", "tdor", "originalyear", "original_year", "tory",
];

/// The release date, as precise as any tag of the same year gives it.
fn release_date(tag: impl Fn(&str) -> Option<String>) -> Option<String> {
    let dates: Vec<String> = DATE_TAGS.iter().filter_map(|k| normalize_date(&tag(k)?)).collect();
    let year = &dates.first()?[..4];
    // "date=2011" with "tdrl=2011-05-23" means 2011-05-23; other years are other releases.
    dates.iter().filter(|d| d.starts_with(year)).max_by_key(|d| d.len()).cloned()
}

/// "2011-05-23T07:00:00Z", "2011/5/23", "20110523", "2011" to YYYY[-MM[-DD]].
fn normalize_date(s: &str) -> Option<String> {
    let s = s.trim();
    let parts: Vec<&str> = if s.len() >= 8 && s.as_bytes()[..8].iter().all(u8::is_ascii_digit) {
        vec![&s[..4], &s[4..6], &s[6..8]]
    } else {
        s.split(['-', '/', '.', 'T', ' ']).take(3).collect()
    };
    let year: u32 = parts.first().filter(|y| y.len() == 4)?.parse().ok().filter(|&y| y > 0)?;
    let mut out = format!("{year:04}");
    let field = |i: usize, max: u32| parts.get(i).and_then(|p| p.parse::<u32>().ok()).filter(|v| (1..=max).contains(v));
    if let Some(m) = field(1, 12) {
        out += &format!("-{m:02}");
        if let Some(d) = field(2, 31) {
            out += &format!("-{d:02}");
        }
    }
    Some(out)
}

/// The lead artist: "A feat. B" and "A; B" are A's.
fn primary_artist(artist: &str) -> String {
    let lower = artist.to_ascii_lowercase();
    let cut = [" feat.", " feat ", " ft.", " ft ", " featuring ", " (feat", " [feat", " (ft.", " [ft.", ";"]
        .iter()
        .filter_map(|p| lower.find(p))
        .min()
        .unwrap_or(artist.len());
    let lead = artist[..cut].trim();
    if lead.is_empty() { artist.trim().to_string() } else { lead.to_string() }
}

/// The nearest folder that isn't a season folder ("Season 2", "S02", "Specials").
fn show_folder(dirs: &[String]) -> Option<String> {
    dirs.iter().rev().find(|d| !names::is_season_folder(d)).cloned()
}

/// Describes every catalogued item again from what's stored, after the rules change.
pub fn redescribe(db: &Db, libraries: &[Library]) -> Result<usize> {
    let mut n = 0;
    for lib in libraries {
        for old in db.items(0, &lib.name)? {
            let mut item = describe(lib, Path::new(&old.path), old.info.clone());
            item.mtime = old.mtime;
            item.size = old.size;
            db.upsert(&item)?;
            n += 1;
        }
    }
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::probe::{AudioStream, VideoStream};

    fn lib() -> Library {
        Library { name: "L".into(), path: "/media".into() }
    }

    fn video() -> MediaInfo {
        MediaInfo {
            video: Some(VideoStream {
                index: 0, codec: "h264".into(), tag: String::new(), width: 1920, height: 1080,
                pix_fmt: String::new(), color_transfer: String::new(), dv_profile: None,
            }),
            ..Default::default()
        }
    }

    #[test]
    fn episodes_name_their_show_from_the_file_or_the_folders() {
        let it = describe(&lib(), Path::new("/media/TV/Good Show/Season 1/Good.Show.S01E03.Bad.Day.mkv"), video());
        assert_eq!((it.kind.as_str(), it.show.as_deref()), ("episode", Some("Good Show")));
        assert_eq!((it.season, it.episode, it.title.as_str()), (Some(1), Some(3), "Bad Day"));

        let bare = describe(&lib(), Path::new("/media/Other Show/Season 02/S02E01.mkv"), video());
        assert_eq!((bare.show.as_deref(), bare.title.as_str()), (Some("Other Show"), "Episode 1"));
    }

    #[test]
    fn other_videos_are_films_and_audio_is_music_in_the_same_folder() {
        let film = describe(&lib(), Path::new("/media/Mixed/Blade Runner 2049 (2017).mkv"), video());
        assert_eq!((film.kind.as_str(), film.title.as_str(), film.year), ("movie", "Blade Runner 2049", Some(2017)));

        let mut info = MediaInfo::default();
        info.audio.push(AudioStream { index: 0, codec: "flac".into(), channels: 2, language: None, ..Default::default() });
        info.tags.insert("title".into(), "Song".into());
        info.tags.insert("track".into(), "4/12".into());
        let it = describe(&lib(), Path::new("/media/Mixed/Artist X/Album Y/04 song.flac"), info);
        assert_eq!((it.kind.as_str(), it.title.as_str(), it.track), ("track", "Song", Some(4)));
        assert_eq!((it.artist.as_deref(), it.album.as_deref()), (Some("Artist X"), Some("Album Y")));
    }

    fn track(tags: &[(&str, &str)]) -> MediaInfo {
        let mut info = MediaInfo::default();
        info.audio.push(AudioStream { index: 0, codec: "flac".into(), channels: 2, sample_rate: Some(96000), bit_depth: Some(24), ..Default::default() });
        info.bit_rate = Some(2_800_000);
        info.tags = tags.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        info
    }

    fn song(tags: &[(&str, &str)]) -> Item {
        describe(&lib(), Path::new("/media/Folder Artist/Folder Album/01 x.flac"), track(tags))
    }

    #[test]
    fn album_artist_and_track_artist_are_kept_apart() {
        let it = song(&[("artist", "Daft Punk feat. Pharrell Williams"), ("album_artist", "Daft Punk"), ("album", "RAM")]);
        assert_eq!(it.artist.as_deref(), Some("Daft Punk feat. Pharrell Williams"));
        assert_eq!(it.album_artist.as_deref(), Some("Daft Punk"));

        // Without an album artist, a featured guest doesn't split the album.
        for artist in ["Daft Punk feat. Pharrell Williams", "Daft Punk (feat. Pharrell Williams)", "Daft Punk ft. X", "Daft Punk Featuring X", "Daft Punk; Pharrell Williams"] {
            assert_eq!(song(&[("artist", artist)]).album_artist.as_deref(), Some("Daft Punk"), "{artist}");
        }
        assert_eq!(song(&[("artist", "Ft. Lauderdale")]).album_artist.as_deref(), Some("Ft. Lauderdale"));

        // Compilations: each track keeps its artist; the album is by various artists unless tagged.
        let comp = song(&[("artist", "Nina Simone"), ("compilation", "1")]);
        assert_eq!((comp.artist.as_deref(), comp.album_artist.as_deref()), (Some("Nina Simone"), Some(VARIOUS)));
        let tagged = song(&[("artist", "Nina Simone"), ("compilation", "1"), ("albumartist", "DJ Mix")]);
        assert_eq!(tagged.album_artist.as_deref(), Some("DJ Mix"));

        // No tags at all: the folders name both.
        let bare = song(&[]);
        assert_eq!((bare.artist.as_deref(), bare.album_artist.as_deref(), bare.album.as_deref()), (Some("Folder Artist"), Some("Folder Artist"), Some("Folder Album")));
    }

    #[test]
    fn release_dates_from_any_tag_format() {
        let date = |tags: &[(&str, &str)]| { let it = song(tags); (it.release_date, it.year) };
        let full = (Some("2013-05-17".to_string()), Some(2013));
        assert_eq!(date(&[("date", "2013-05-17")]), full, "Vorbis / ID3v2.4 TDRC");
        assert_eq!(date(&[("date", "2013-05-17T07:00:00Z")]), full, "MP4 ©day");
        assert_eq!(date(&[("date", "20130517")]), full);
        assert_eq!(date(&[("date", "2013/5/17")]), full);
        assert_eq!(date(&[("tdrc", "2013-05-17")]), full, "frame kept by id");
        assert_eq!(date(&[("date", "2013"), ("tdrl", "2013-05-17")]), full, "a bare year refined by the same year");
        assert_eq!(date(&[("year", "2013")]), (Some("2013".into()), Some(2013)));
        assert_eq!(date(&[("date", "2013-05")]), (Some("2013-05".into()), Some(2013)));
        assert_eq!(date(&[("originaldate", "1999-01-02")]), (Some("1999-01-02".into()), Some(1999)));
        assert_eq!(date(&[("tdor", "1999")]), (Some("1999".into()), Some(1999)));
        assert_eq!(date(&[("date", "2013"), ("originaldate", "1999-01-02")]), (Some("2013".into()), Some(2013)), "this release, not the original");
        assert_eq!(date(&[("date", "unknown"), ("tory", "1987")]), (Some("1987".into()), Some(1987)));
        assert_eq!(date(&[("date", "")]), (None, None));
    }

    #[test]
    fn genre_label_composer_and_quality() {
        let it = song(&[("genre", "Electronic"), ("publisher", "Columbia"), ("composer", "Thomas Bangalter")]);
        assert_eq!((it.genre.as_deref(), it.label.as_deref(), it.composer.as_deref()), (Some("Electronic"), Some("Columbia"), Some("Thomas Bangalter")));
        assert_eq!(song(&[("label", "Daft Life"), ("publisher", "Columbia")]).label.as_deref(), Some("Daft Life"));
        assert_eq!(song(&[("organization", "Blue Note")]).label.as_deref(), Some("Blue Note"));

        let q = it.quality.unwrap();
        assert_eq!((q.codec.as_str(), q.lossless, q.sample_rate, q.bit_depth, q.bitrate), ("flac", true, Some(96000), Some(24), Some(2_800_000)));
        let mut lossy = track(&[]);
        lossy.audio[0] = AudioStream { index: 0, codec: "mp3".into(), channels: 2, sample_rate: Some(44100), bit_depth: Some(16), bit_rate: Some(320_000), ..Default::default() };
        let q = describe(&lib(), Path::new("/media/a.mp3"), lossy).quality.unwrap();
        assert_eq!((q.lossless, q.bit_depth, q.bitrate), (false, None, Some(320_000)));
    }

    #[test]
    fn redescribe_reclassifies_and_keeps_ids() {
        let db = Db::memory();
        db.upsert(&Item { library: "L".into(), kind: "movie".into(), path: "/media/Show/Show.S01E02.mkv".into(), title: "Show S01E02".into(), info: video(), ..Default::default() }).unwrap();
        let id = db.items(0, "L").unwrap()[0].id;
        assert_eq!(redescribe(&db, &[lib()]).unwrap(), 1);
        let it = db.item(0, id).unwrap().unwrap();
        assert_eq!((it.kind.as_str(), it.show.as_deref(), it.episode), ("episode", Some("Show"), Some(2)));
    }
}
