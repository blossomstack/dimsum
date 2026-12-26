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

pub async fn scan(db: &Db, ffprobe: &str, lib: &Library) -> Result<Summary> {
    let mut known = db.stamps(&lib.name)?;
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
        item.kind = "track".into();
        item.title = tag("title").unwrap_or_else(|| stem.clone());
        item.artist = tag("album_artist").or_else(|| tag("artist")).or_else(|| dirs.iter().rev().nth(1).cloned());
        item.album = tag("album").or_else(|| dirs.last().cloned());
        item.track = number("track");
        item.disc = number("disc");
        item.year = tag("date").and_then(|d| d.get(..4)?.parse().ok());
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
        item.year = year.or_else(|| tag("date").and_then(|d| d.get(..4)?.parse().ok()));
    }
    item.info = info;
    item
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
        info.audio.push(AudioStream { index: 0, codec: "flac".into(), channels: 2, language: None });
        info.tags.insert("title".into(), "Song".into());
        info.tags.insert("track".into(), "4/12".into());
        let it = describe(&lib(), Path::new("/media/Mixed/Artist X/Album Y/04 song.flac"), info);
        assert_eq!((it.kind.as_str(), it.title.as_str(), it.track), ("track", "Song", Some(4)));
        assert_eq!((it.artist.as_deref(), it.album.as_deref()), (Some("Artist X"), Some("Album Y")));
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
