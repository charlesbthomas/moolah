use rusqlite::{Connection, OptionalExtension, params};
use uuid::Uuid;

use crate::{CoreError, Result};

/// Bump when adding a migration below.
pub const SCHEMA_VERSION: i64 = 1;

/// Ordered migrations. Index `i` upgrades the schema from version `i` to `i + 1`.
/// Migrations must never touch `events` rows; old events live forever and are
/// upcast in code instead (see `event.rs`).
const MIGRATIONS: &[&str] = &[r#"
-- The source of truth. Append-only, enforced by triggers below.
CREATE TABLE events (
    seq             INTEGER PRIMARY KEY AUTOINCREMENT,
    event_id        TEXT    NOT NULL UNIQUE,
    recorded_at     TEXT    NOT NULL,
    type            TEXT    NOT NULL,
    version         INTEGER NOT NULL,
    aggregate_id    TEXT    NOT NULL,
    source          TEXT    NOT NULL,
    idempotency_key TEXT    UNIQUE,
    payload         TEXT    NOT NULL
);
CREATE INDEX events_aggregate ON events(aggregate_id, seq);

CREATE TRIGGER events_no_update BEFORE UPDATE ON events
BEGIN SELECT RAISE(ABORT, 'events are append-only'); END;

CREATE TRIGGER events_no_delete BEFORE DELETE ON events
BEGIN SELECT RAISE(ABORT, 'events are append-only'); END;

-- Projections: derived, disposable, rebuilt by Tenant::rebuild_projections.
CREATE TABLE accounts (
    id          TEXT PRIMARY KEY,
    name        TEXT NOT NULL,
    kind        TEXT NOT NULL,
    opened_seq  INTEGER NOT NULL
);

CREATE TABLE categories (
    id          TEXT PRIMARY KEY,
    name        TEXT NOT NULL,
    group_name  TEXT NOT NULL
);

CREATE TABLE transactions (
    id           TEXT PRIMARY KEY,
    account_id   TEXT NOT NULL,
    date         TEXT NOT NULL,
    payee        TEXT NOT NULL,
    memo         TEXT,
    amount_cents INTEGER NOT NULL,
    category_id  TEXT,
    voided       INTEGER NOT NULL DEFAULT 0,
    recorded_seq INTEGER NOT NULL
);
CREATE INDEX transactions_account ON transactions(account_id, date);
CREATE INDEX transactions_category ON transactions(category_id, date);

CREATE TABLE allocations (
    category_id  TEXT NOT NULL,
    month        TEXT NOT NULL,
    amount_cents INTEGER NOT NULL,
    PRIMARY KEY (category_id, month)
);
"#];

pub(crate) fn configure(conn: &Connection) -> Result<()> {
    conn.pragma_update(None, "journal_mode", "WAL")?;
    conn.pragma_update(None, "synchronous", "NORMAL")?;
    conn.pragma_update(None, "foreign_keys", "ON")?;
    conn.busy_timeout(std::time::Duration::from_secs(5))?;
    Ok(())
}

/// Creates the metadata table, assigns a stable `db_id` on first open, and runs
/// any pending migrations. Idempotent.
pub(crate) fn migrate(conn: &mut Connection) -> Result<(i64, Uuid)> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);",
    )?;

    let current: i64 = conn
        .query_row(
            "SELECT value FROM meta WHERE key = 'schema_version'",
            [],
            |r| r.get::<_, String>(0),
        )
        .optional()?
        .map(|v| v.parse().unwrap_or(0))
        .unwrap_or(0);

    if current > SCHEMA_VERSION {
        return Err(CoreError::SchemaTooNew {
            found: current,
            supported: SCHEMA_VERSION,
        });
    }

    let tx = conn.transaction()?;
    for (i, sql) in MIGRATIONS.iter().enumerate().skip(current as usize) {
        tx.execute_batch(sql)?;
        tx.execute(
            "INSERT INTO meta(key, value) VALUES ('schema_version', ?1)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![(i as i64 + 1).to_string()],
        )?;
    }
    tx.execute(
        "INSERT OR IGNORE INTO meta(key, value) VALUES ('db_id', ?1)",
        params![Uuid::new_v4().to_string()],
    )?;
    let db_id: String = tx.query_row("SELECT value FROM meta WHERE key = 'db_id'", [], |r| {
        r.get(0)
    })?;
    tx.commit()?;

    let db_id = Uuid::parse_str(&db_id).map_err(|e| CoreError::Invalid(e.to_string()))?;
    Ok((SCHEMA_VERSION, db_id))
}
