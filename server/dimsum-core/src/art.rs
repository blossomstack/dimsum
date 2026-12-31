//! One picture per item: a poster or cover next to the file, embedded cover
//! art, or a frame grabbed from the video (`MediaWorker::thumbnail`).

use std::path::{Path, PathBuf};

use crate::db::Item;

const NAMES: &[&str] = &["poster", "cover", "folder", "front"];
const EXTS: &[&str] = &["jpg", "jpeg", "png"];

/// A picture already on disk for this item: `<file>.jpg` or `<file>-poster.jpg`
/// beside it, then a poster/cover/folder image in its folder or the one above.
pub fn local(item: &Item) -> Option<PathBuf> {
    let path = Path::new(&item.path);
    let stem = path.file_stem()?.to_string_lossy();
    let dir = path.parent()?;
    let mut candidates = Vec::new();
    for ext in EXTS {
        candidates.push(dir.join(format!("{stem}.{ext}")));
        candidates.push(dir.join(format!("{stem}-poster.{ext}")));
    }
    for d in [Some(dir), dir.parent()].into_iter().flatten() {
        for name in NAMES {
            for ext in EXTS {
                candidates.push(d.join(format!("{name}.{ext}")));
            }
        }
    }
    candidates.into_iter().find(|p| p.is_file())
}
