//! `Jobs` on tokio: tasks, and the IPTV and cover queues their workers drain.

use std::sync::{Arc, OnceLock, Weak};

use dimsum_core::api::{self, App};
use dimsum_core::covers::Covers;
use dimsum_core::db::Item;
use dimsum_core::jobs::{Jobs, Task};

use crate::iptv::Iptv;

pub struct Tokio {
    app: OnceLock<Weak<App>>,
    iptv: Arc<Iptv>,
    covers: Arc<Covers>,
}

impl Tokio {
    pub fn new(iptv: Arc<Iptv>, covers: Arc<Covers>) -> Self {
        Self { app: OnceLock::new(), iptv, covers }
    }

    /// The app rescans run against; it holds these jobs, so it comes after them.
    pub fn attach(&self, app: &Arc<App>) {
        let _ = self.app.set(Arc::downgrade(app));
    }
}

impl Jobs for Tokio {
    fn rescan(&self) {
        if let Some(app) = self.app.get().and_then(Weak::upgrade) {
            tokio::spawn(async move { api::rescan(&app, true).await });
        }
    }

    fn refresh_iptv_source(&self, id: i64) {
        self.iptv.trigger_refresh(id);
    }

    fn fetch_cover(&self, item: &Item) -> bool {
        self.covers.enqueue(item)
    }

    fn spawn(&self, task: Task) {
        tokio::spawn(task);
    }
}
