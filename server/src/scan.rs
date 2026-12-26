//! Walks each library folder and keeps the catalog in step with the disk.

use std::path::Path;
use std::time::UNIX_EPOCH;

use anyhow::Result;
use walkdir::WalkDir;

use crate::config::{Library, LibraryKind};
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
    let wanted = if lib.kind == LibraryKind::Music { AUDIO_EXT } else { VIDEO_EXT };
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
                .is_some_and(|x| wanted.contains(&x.to_lowercase().as_str()))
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

/// Catalog fields for one file: tags first, then the file and folder names.
pub fn describe(lib: &Library, path: &Path, info: MediaInfo) -> Item {
    let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let tag = |k: &str| info.tags.get(k).map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
    let number = |k: &str| tag(k).and_then(|v| v.split('/').next()?.trim().parse::<i64>().ok());
    // The first folder under the library root names a show; parents name albums and artists.
    let rel = path.strip_prefix(&lib.path).unwrap_or(path);
    let dirs: Vec<String> = rel.parent().map(|p| p.iter().map(|c| c.to_string_lossy().into_owned()).collect()).unwrap_or_default();

    let mut item = Item {
        library: lib.name.clone(),
        path: path.to_string_lossy().into_owned(),
        duration: info.duration,
        ..Default::default()
    };
    match lib.kind {
        LibraryKind::Movies => {
            let (title, year) = names::movie(&stem);
            item.kind = "movie".into();
            item.title = tag("title").unwrap_or(title);
            item.year = year.or_else(|| tag("date").and_then(|d| d.get(..4)?.parse().ok()));
        }
        LibraryKind::Shows => {
            item.kind = "episode".into();
            item.show = Some(dirs.first().cloned().unwrap_or_else(|| names::movie(&stem).0));
            match names::episode(&stem) {
                Some((s, e, title)) => {
                    item.season = Some(s);
                    item.episode = Some(e);
                    item.title = if title.is_empty() { format!("Episode {e}") } else { title };
                }
                None => item.title = names::movie(&stem).0,
            }
        }
        LibraryKind::Music => {
            item.kind = "track".into();
            item.title = tag("title").unwrap_or_else(|| stem.clone());
            item.artist = tag("album_artist").or_else(|| tag("artist")).or_else(|| dirs.iter().rev().nth(1).cloned());
            item.album = tag("album").or_else(|| dirs.last().cloned());
            item.track = number("track");
            item.disc = number("disc");
            item.year = tag("date").and_then(|d| d.get(..4)?.parse().ok());
        }
    }
    item.info = info;
    item
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lib(kind: LibraryKind) -> Library {
        Library { name: "L".into(), kind, path: "/media".into() }
    }

    #[test]
    fn episode_takes_show_from_first_folder() {
        let it = describe(&lib(LibraryKind::Shows), Path::new("/media/Good Show/Season 1/Good.Show.S01E03.Bad.Day.mkv"), MediaInfo::default());
        assert_eq!(it.show.as_deref(), Some("Good Show"));
        assert_eq!((it.season, it.episode), (Some(1), Some(3)));
        assert_eq!(it.title, "Bad Day");
    }

    #[test]
    fn track_prefers_tags_then_folders() {
        let mut info = MediaInfo::default();
        info.tags.insert("title".into(), "Song".into());
        info.tags.insert("track".into(), "4/12".into());
        let it = describe(&lib(LibraryKind::Music), Path::new("/media/Artist X/Album Y/04 song.flac"), info);
        assert_eq!(it.title, "Song");
        assert_eq!(it.track, Some(4));
        assert_eq!(it.artist.as_deref(), Some("Artist X"));
        assert_eq!(it.album.as_deref(), Some("Album Y"));
    }
}
