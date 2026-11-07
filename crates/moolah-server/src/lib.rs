//! HTTP wrapper around the Moolah engine.
//!
//! Request flow: bearer token → control plane → `customer_id` → tenant handle
//! → command/query on that customer's own SQLite file. All state lives here;
//! clients are stateless views.

mod auth;
mod error;
pub mod provision;
mod routes;
mod tenants;

use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use moolah_control::ControlPlane;

pub use routes::router;
pub use tenants::TenantManager;

#[derive(Clone)]
pub struct AppState {
    pub control: Arc<Mutex<ControlPlane>>,
    pub tenants: Arc<TenantManager>,
}

impl AppState {
    /// Opens (creating if needed) `<data_dir>/control.db` and prepares the
    /// tenant manager for `<data_dir>/tenant-*.db` files.
    pub fn open(data_dir: impl AsRef<Path>) -> anyhow::Result<Self> {
        let data_dir: PathBuf = data_dir.as_ref().to_path_buf();
        std::fs::create_dir_all(&data_dir)?;
        let control = ControlPlane::open(data_dir.join("control.db"))?;
        Ok(Self {
            control: Arc::new(Mutex::new(control)),
            tenants: Arc::new(TenantManager::new(data_dir, 256)),
        })
    }
}
