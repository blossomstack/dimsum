//! Work that outlives the request asking for it. Native: tokio tasks and in-process
//! queues. Under wisp (scale to zero, no background work): calls to the native worker,
//! which owns the schedules (periodic rescan, backfills, EPG refresh).

use std::future::Future;
use std::pin::Pin;

use crate::db::Item;

pub type Task = Pin<Box<dyn Future<Output = ()> + Send + 'static>>;

pub trait Jobs: Send + Sync {
    /// Scan every library again, then the backfills that follow a scan. Returns at once.
    fn rescan(&self);
    /// Refresh an IPTV source's channels and EPG soon. Returns at once.
    fn refresh_iptv_source(&self, id: i64);
    /// Queue a track's album for an online cover lookup. False if it is cached, missed
    /// recently or already queued.
    fn fetch_cover(&self, item: &Item) -> bool;
    /// Run `task` to the end even if the request that started it goes away.
    fn spawn(&self, task: Task);
}
