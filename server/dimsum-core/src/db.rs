//! The catalog, viewers and IPTV state: the types handlers see, and `Store`, the database
//! behind them (SQLite in the native server).

use std::sync::Arc;

use anyhow::Result;
use serde::{Deserialize, Serialize};

use crate::probe::{Keyframes, MediaInfo};

/// The database. Calls are synchronous and short, one statement or transaction each.
pub type Db = Arc<dyn Store>;

pub trait Store: Send + Sync {
    /// (mtime, size) of every file already catalogued in a library.
    fn stamps(&self, library: &str) -> Result<std::collections::HashMap<String, (i64, i64)>>;
    /// Insert or refresh by path; the id of an existing path is kept.
    fn upsert(&self, it: &Item) -> Result<()>;
    /// Makes the next scan probe every track again, e.g. after probing learns new fields.
    /// Ids, and so watch data, stay.
    fn reprobe_tracks(&self) -> Result<usize>;
    fn remove_paths(&self, paths: &[String]) -> Result<()>;
    /// Forgets folders no longer in the config: their items (and progress and
    /// favorites on them), and viewers' grants, so a folder added later under an old name
    /// isn't shown to viewers who were given the old one.
    fn forget_unregistered(&self, registered: &[String]) -> Result<()>;
    /// The item with `viewer`'s progress (0 for none).
    fn item(&self, viewer: i64, id: i64) -> Result<Option<Item>>;
    fn items(&self, viewer: i64, library: &str) -> Result<Vec<Item>>;
    /// One page of a folder's items, `sort`ed by title (as `items`) or newest first.
    /// Also returns how many there are in all.
    fn items_page(&self, viewer: i64, library: &str, sort: Sort, limit: Option<usize>, offset: usize) -> Result<(Vec<Item>, usize)>;
    /// Films and shows in `libraries`, newest first. A show is as new as its newest
    /// episode; it comes with its first episode for a cover.
    fn recent(&self, viewer: i64, libraries: &[String], limit: usize) -> Result<Vec<Recent>>;
    /// Records where playback stopped. The last 8% (the credits) counts as
    /// watched and starts over next time.
    fn set_progress(&self, viewer: i64, id: i64, position: f64, duration: f64) -> Result<()>;
    fn set_watched(&self, viewer: i64, id: i64, watched: bool) -> Result<()>;
    /// Videos to pick up again, most recent first: ones stopped part-way, and
    /// the next unwatched episode of each show whose last-played episode was finished.
    /// `sees` filters out what the viewer may not see before the limit applies.
    fn continue_watching(&self, viewer: i64, limit: usize, sees: &dyn Fn(&Item) -> bool) -> Result<Vec<Item>>;
    /// Items whose title, show, artist, album artist or album contains `query`.
    fn search(&self, viewer: i64, query: &str, limit: usize, sees: &dyn Fn(&Item) -> bool) -> Result<Vec<Item>>;
    /// Bumped when the rules that describe files change, so the catalog is redone once.
    fn catalog_version(&self) -> Result<i64>;
    fn set_catalog_version(&self, v: i64) -> Result<()>;
    /// Persistent key-value metadata (e.g. IPTV HMAC signing key).
    fn get_meta(&self, key: &str) -> Result<Option<String>>;
    fn set_meta(&self, key: &str, value: &str) -> Result<()>;
    fn has_owner(&self) -> Result<bool>;
    fn viewers(&self) -> Result<Vec<Viewer>>;
    fn viewer(&self, id: i64) -> Result<Option<Viewer>>;
    fn create_viewer(&self, name: &str, secret: Option<&str>, owner: bool, libraries: &[String]) -> Result<i64>;
    /// `secret`: None keeps it, Some(None) removes it.
    /// `libraries`: None keeps existing folder selection (and `libraries_scoped`); Some updates it and marks `libraries_scoped = 1`.
    fn update_viewer(&self, id: i64, name: &str, secret: Option<Option<&str>>, libraries: Option<&[String]>) -> Result<()>;
    fn delete_viewer(&self, id: i64) -> Result<()>;
    /// Marks a favorite; marking it again keeps when it was first added.
    fn add_favorite(&self, viewer: i64, fav: &Favorite) -> Result<()>;
    fn remove_favorite(&self, viewer: i64, fav: &Favorite) -> Result<()>;
    /// A viewer's favorites, newest first.
    fn favorites(&self, viewer: i64) -> Result<Vec<Favorite>>;
    /// Counts a sign-in try for `viewer` at `now` (unix secs) before the code is checked, so
    /// tries sent at once, or to other instances, can't all slip past the lock while the slow
    /// check runs. False while locked: [`LOGIN_TRIES`] tries within [`LOGIN_LOCK_SECS`] of each other.
    fn login_attempt(&self, viewer: i64, now: i64) -> Result<bool>;
    /// The right code: forget the misses.
    fn login_succeeded(&self, viewer: i64) -> Result<()>;
    fn add_session(&self, token_hash: &str, viewer: i64) -> Result<()>;
    fn session(&self, token_hash: &str) -> Result<Option<i64>>;
    fn delete_session(&self, token_hash: &str) -> Result<()>;
    /// None also for the bare arrays stored before sizes were kept, so they're read again.
    fn keyframes(&self, id: i64) -> Result<Option<Keyframes>>;
    /// Items whose keyframes haven't been read (or were stored before sizes were kept).
    fn ids_without_keyframes(&self) -> Result<std::collections::HashSet<i64>>;
    /// Replaces what probing said about an item, keeping everything else (keyframes included).
    fn set_info(&self, id: i64, info: &MediaInfo) -> Result<()>;
    fn set_keyframes(&self, id: i64, keyframes: &Keyframes) -> Result<()>;
    fn iptv_sources(&self) -> Result<Vec<IptvSource>>;
    fn iptv_source(&self, id: i64) -> Result<Option<IptvSource>>;
    fn create_iptv_source(&self, name: &str, url: &str, epg_url: Option<&str>, refresh_secs: i64) -> Result<IptvSource>;
    fn update_iptv_source(
        &self,
        id: i64,
        name: &str,
        url: &str,
        epg_url: Option<&str>,
        enabled: bool,
        refresh_secs: i64,
    ) -> Result<Option<IptvSource>>;
    fn delete_iptv_source(&self, id: i64) -> Result<bool>;
    fn iptv_due_sources(&self, now: i64) -> Result<Vec<IptvSource>>;
    fn iptv_record_error(&self, source_id: i64, error: &str) -> Result<()>;
    fn iptv_mark_refreshed(&self, source_id: i64, now: i64, error: Option<&str>) -> Result<()>;
    /// Replace a source's channels in one transaction, preserving channel IDs
    /// by matching `(source_id, tvg_id)` (when `tvg_id` is non-empty) or `(source_id, url)`
    /// so viewer favorites stay intact across playlist updates.
    fn iptv_replace_channels(&self, source_id: i64, channels: &[IptvChannelInput], now: i64) -> Result<usize>;
    fn iptv_replace_epg(&self, source_id: i64, programs: &[IptvEpgProgram]) -> Result<usize>;
    /// Viewer-safe summaries of enabled IPTV sources that have channels.
    fn iptv_source_summaries(&self) -> Result<Vec<IptvSourceSummary>>;
    fn iptv_groups(&self, source_id: Option<i64>) -> Result<Vec<IptvGroup>>;
    fn iptv_channels(
        &self,
        viewer: i64,
        filter: &IptvChannelFilter<'_>,
    ) -> Result<(Vec<IptvChannel>, usize)>;
    /// Load a single channel from an enabled source.
    fn iptv_channel(&self, viewer: i64, id: i64) -> Result<Option<IptvChannel>>;
    fn add_iptv_favorite(&self, viewer: i64, channel_id: i64) -> Result<()>;
    fn remove_iptv_favorite(&self, viewer: i64, channel_id: i64) -> Result<()>;
    /// `(now, next)` EPG entries at `now` (unix secs) for `channels`, given as
    /// `(source_id, channel_tvg_id)`, keyed the same way. Reads at most two programmes per
    /// channel; empty tvg ids and channels without a programme are left out.
    fn iptv_epg_now_next(&self, now: i64, channels: &[(i64, String)]) -> Result<IptvEpgNowNextMap>;
}

/// Five wrong tries lock a viewer for a minute, so a 4-digit PIN can't be run through.
pub const LOGIN_TRIES: i64 = 5;
pub const LOGIN_LOCK_SECS: i64 = 60;

#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct Item {
    pub id: i64,
    pub library: String,
    pub kind: String,
    #[serde(skip)]
    pub path: String,
    #[serde(skip)]
    pub mtime: i64,
    #[serde(skip)]
    pub size: i64,
    pub title: String,
    pub year: Option<i64>,
    pub show: Option<String>,
    pub season: Option<i64>,
    pub episode: Option<i64>,
    /// The track's own artist, featured artists included.
    pub artist: Option<String>,
    pub album: Option<String>,
    /// Who the album is by; albums group on this. "Various Artists" for compilations.
    pub album_artist: Option<String>,
    /// As precise as the tags say: YYYY, YYYY-MM or YYYY-MM-DD.
    pub release_date: Option<String>,
    pub genre: Option<String>,
    pub label: Option<String>,
    pub composer: Option<String>,
    /// Audio quality of a track.
    pub quality: Option<crate::probe::Quality>,
    pub disc: Option<i64>,
    pub track: Option<i64>,
    pub duration: f64,
    #[serde(skip)]
    pub info: MediaInfo,
    /// Where playback stopped, in seconds.
    pub position: f64,
    pub watched: bool,
    /// The viewer marked it a favorite.
    pub favorite: bool,
    /// Unix seconds it joined the catalog; see `scan::scan`.
    pub added: i64,
}

/// Something a viewer marks as a favorite. Shows, albums and artists aren't
/// rows in the catalog, so they're kept by name and survive any rescan.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Favorite {
    /// A film, episode or track.
    Item { id: i64 },
    Show { library: String, name: String },
    /// Without a library, the album in any folder.
    Album {
        #[serde(default)]
        library: Option<String>,
        #[serde(default)]
        album_artist: Option<String>,
        album: String,
    },
    Artist { name: String },
}

impl Favorite {
    /// (kind, item_id, library, artist, name) as stored.
    pub fn key(&self) -> (&str, i64, &str, &str, &str) {
        match self {
            Favorite::Item { id } => ("item", *id, "", "", ""),
            Favorite::Show { library, name } => ("show", 0, library, "", name),
            Favorite::Album { library, album_artist, album } => {
                ("album", 0, library.as_deref().unwrap_or(""), album_artist.as_deref().unwrap_or(""), album)
            }
            Favorite::Artist { name } => ("artist", 0, "", "", name),
        }
    }
}

/// How a page of a folder's items is ordered.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Sort {
    /// Shows, artists and albums together, as `GET /items` without paging.
    Title,
    /// Newest first.
    Added,
}

/// An entry in Recently Added.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Recent {
    Movie(Box<Item>),
    Show(RecentShow),
}

#[derive(Debug, Clone, Serialize)]
pub struct RecentShow {
    pub library: String,
    pub name: String,
    /// When its newest episode was added.
    pub added: i64,
    /// The newest episode.
    pub latest: i64,
    /// The first episode, for `/image`.
    pub cover: i64,
    pub seasons: usize,
    pub episodes: usize,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct IptvSource {
    pub id: i64,
    pub name: String,
    pub url: String,
    pub epg_url: Option<String>,
    pub refresh_secs: i64,
    pub enabled: bool,
    pub last_refreshed: Option<i64>,
    pub last_error: Option<String>,
    pub created_at: i64,
    pub channel_count: i64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct IptvChannelInput {
    pub tvg_id: String,
    pub name: String,
    pub group_name: String,
    pub logo: String,
    pub url: String,
    pub user_agent: Option<String>,
    pub referrer: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct IptvChannel {
    pub id: i64,
    pub source_id: i64,
    pub tvg_id: String,
    pub name: String,
    pub group_name: String,
    pub logo: String,
    pub url: String,
    pub user_agent: Option<String>,
    pub referrer: Option<String>,
    pub position: i64,
    pub updated_at: i64,
    pub favorite: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct IptvEpgProgram {
    pub channel_tvg_id: String,
    pub start: i64,
    pub stop: i64,
    pub title: String,
    pub description: String,
}

#[derive(Debug, Clone, Default)]
pub struct IptvChannelFilter<'a> {
    pub group: Option<&'a str>,
    pub q: Option<&'a str>,
    pub source_id: Option<i64>,
    pub favorites_only: bool,
    pub limit: Option<usize>,
    pub offset: Option<usize>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct IptvSourceSummary {
    pub id: i64,
    pub name: String,
    pub channel_count: i64,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct IptvGroup {
    pub name: String,
    pub count: i64,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct IptvNow {
    pub title: String,
    pub description: String,
    pub start: i64,
    pub stop: i64,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct IptvNext {
    pub title: String,
    pub start: i64,
    pub stop: i64,
}

pub type IptvEpgNowNextMap = std::collections::HashMap<(i64, String), (Option<IptvNow>, Option<IptvNext>)>;

#[derive(Debug, Clone)]
pub struct Viewer {
    pub id: i64,
    pub name: String,
    pub secret: Option<String>,
    pub owner: bool,
    /// True once an owner has explicitly picked folders; false means all registered folders.
    pub libraries_scoped: bool,
    /// Registered folders this viewer sees (or selected folders for a scoped owner).
    pub libraries: Vec<String>,
}
