//! `scan::redescribe` against the real store.

use std::sync::Arc;

use dimsum_core::config::Library;
use dimsum_core::db::{Db, Item};
use dimsum_core::probe::{MediaInfo, VideoStream};
use dimsum_core::scan::redescribe;

use crate::sqlite::Sqlite;

fn db() -> Db {
    Arc::new(Sqlite::memory())
}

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
fn redescribe_reclassifies_and_keeps_ids() {
    let db = db();
    db.upsert(&Item { library: "L".into(), kind: "movie".into(), path: "/media/Show/Show.S01E02.mkv".into(), title: "Show S01E02".into(), info: video(), ..Default::default() }).unwrap();
    let id = db.items(0, "L").unwrap()[0].id;
    assert_eq!(redescribe(&db, &[lib()]).unwrap(), 1);
    let it = db.item(0, id).unwrap().unwrap();
    assert_eq!((it.kind.as_str(), it.show.as_deref(), it.episode), ("episode", Some("Show"), Some(2)));
}
