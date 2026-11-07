//! The Moolah engine for a single tenant.
//!
//! `moolah-core` knows nothing about HTTP, auth or other tenants. A [`Tenant`]
//! wraps one SQLite file whose `events` table is the source of truth. Every
//! command appends exactly one event and updates the projection tables in the
//! same transaction; projections are disposable and can be rebuilt by replay.

mod error;
mod event;
mod projection;
mod query;
mod schema;
mod tenant;

pub use error::{CoreError, Result};
pub use event::{EVENT_VERSION, Event};
pub use schema::SCHEMA_VERSION;
pub use tenant::{Applied, Tenant};
