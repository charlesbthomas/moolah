use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Instant,
};

use moolah_api::StreamMessage;
use moolah_core::Tenant;
use tokio::sync::broadcast;
use uuid::Uuid;

/// An open tenant database. The mutex makes it the single writer for that
/// customer; different customers never contend with each other.
pub struct TenantHandle {
    pub tenant: Mutex<Tenant>,
    pub events: broadcast::Sender<StreamMessage>,
}

struct Entry {
    handle: Arc<TenantHandle>,
    last_used: Instant,
}

/// Keeps a bounded set of tenant databases open. When full, the least recently
/// used handle that nobody else holds (no in-flight request, no live event
/// stream) is closed.
pub struct TenantManager {
    data_dir: PathBuf,
    max_open: usize,
    open: Mutex<HashMap<Uuid, Entry>>,
}

impl TenantManager {
    pub fn new(data_dir: PathBuf, max_open: usize) -> Self {
        Self {
            data_dir,
            max_open: max_open.max(1),
            open: Mutex::new(HashMap::new()),
        }
    }

    pub fn path_for(&self, db_file: &str) -> PathBuf {
        self.data_dir.join(db_file)
    }

    /// Blocking: may open a SQLite file and run migrations. Call from
    /// `spawn_blocking`.
    pub fn get(&self, customer_id: Uuid, db_file: &str) -> moolah_core::Result<Arc<TenantHandle>> {
        let mut open = self.open.lock().expect("tenant map poisoned");
        if let Some(entry) = open.get_mut(&customer_id) {
            entry.last_used = Instant::now();
            return Ok(entry.handle.clone());
        }

        if open.len() >= self.max_open {
            let victim = open
                .iter()
                .filter(|(_, e)| Arc::strong_count(&e.handle) == 1)
                .min_by_key(|(_, e)| e.last_used)
                .map(|(id, _)| *id);
            if let Some(id) = victim {
                open.remove(&id);
            }
        }

        // Opening also runs any pending migrations (lazy per-tenant migration).
        let tenant = Tenant::open(self.path_for(db_file))?;
        let (events, _) = broadcast::channel(256);
        let handle = Arc::new(TenantHandle {
            tenant: Mutex::new(tenant),
            events,
        });
        open.insert(
            customer_id,
            Entry {
                handle: handle.clone(),
                last_used: Instant::now(),
            },
        );
        Ok(handle)
    }

    pub fn open_count(&self) -> usize {
        self.open.lock().expect("tenant map poisoned").len()
    }
}
