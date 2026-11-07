//! The account control plane.
//!
//! One shared SQLite database (mutable, unlike tenant databases) holding
//! customers, API tokens, and the tenant registry that maps each customer to
//! their own budget database. Security-relevant changes are recorded in an
//! append-only `audit_log`.
//!
//! This is the piece that would move to Postgres if Moolah ever runs several
//! API servers behind a load balancer.

use std::path::Path;

use rusqlite::{Connection, OptionalExtension, params};
use sha2::{Digest, Sha256};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use uuid::Uuid;

#[derive(Debug, thiserror::Error)]
pub enum ControlError {
    #[error("database error: {0}")]
    Db(#[from] rusqlite::Error),
    #[error("not found: {0}")]
    NotFound(String),
    #[error("invalid: {0}")]
    Invalid(String),
}

pub type Result<T> = std::result::Result<T, ControlError>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TenantStatus {
    /// Registry row exists but the tenant database is not ready yet.
    Provisioning,
    Active,
    Suspended,
}

impl TenantStatus {
    fn as_str(self) -> &'static str {
        match self {
            TenantStatus::Provisioning => "provisioning",
            TenantStatus::Active => "active",
            TenantStatus::Suspended => "suspended",
        }
    }

    fn parse(s: &str) -> Result<Self> {
        Ok(match s {
            "provisioning" => TenantStatus::Provisioning,
            "active" => TenantStatus::Active,
            "suspended" => TenantStatus::Suspended,
            other => return Err(ControlError::Invalid(format!("tenant status {other}"))),
        })
    }
}

/// Where a customer's budget lives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TenantInfo {
    pub customer_id: Uuid,
    /// File name relative to the server's data directory.
    pub db_file: String,
    pub status: TenantStatus,
}

/// The result of authenticating a bearer token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Principal {
    pub customer_id: Uuid,
    pub token_id: Uuid,
}

/// A freshly minted token. The plaintext is shown once and never stored.
#[derive(Debug, Clone)]
pub struct IssuedToken {
    pub token_id: Uuid,
    pub plaintext: String,
}

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS customers (
    id         TEXT PRIMARY KEY,
    name       TEXT NOT NULL,
    created_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS api_tokens (
    id          TEXT PRIMARY KEY,
    token_hash  TEXT NOT NULL UNIQUE,
    customer_id TEXT NOT NULL REFERENCES customers(id),
    label       TEXT NOT NULL,
    created_at  TEXT NOT NULL,
    revoked_at  TEXT
);

CREATE TABLE IF NOT EXISTS tenants (
    customer_id    TEXT PRIMARY KEY REFERENCES customers(id),
    db_file        TEXT NOT NULL UNIQUE,
    status         TEXT NOT NULL,
    schema_version INTEGER,
    created_at     TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS audit_log (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    at          TEXT NOT NULL,
    customer_id TEXT,
    action      TEXT NOT NULL,
    detail      TEXT
);

CREATE TRIGGER IF NOT EXISTS audit_no_update BEFORE UPDATE ON audit_log
BEGIN SELECT RAISE(ABORT, 'audit_log is append-only'); END;
CREATE TRIGGER IF NOT EXISTS audit_no_delete BEFORE DELETE ON audit_log
BEGIN SELECT RAISE(ABORT, 'audit_log is append-only'); END;
"#;

pub struct ControlPlane {
    conn: Connection,
}

impl ControlPlane {
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        Self::init(Connection::open(path)?)
    }

    pub fn open_in_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(conn: Connection) -> Result<Self> {
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        conn.execute_batch(SCHEMA)?;
        Ok(Self { conn })
    }

    /// Step 1 of provisioning: creates the customer, a registry row in
    /// `provisioning` state, and a first API token. The caller then creates the
    /// tenant database and calls [`ControlPlane::mark_active`].
    pub fn create_customer(&mut self, name: &str) -> Result<(TenantInfo, IssuedToken)> {
        let name = name.trim();
        if name.is_empty() {
            return Err(ControlError::Invalid(
                "customer name must not be empty".into(),
            ));
        }
        let customer_id = Uuid::now_v7();
        let db_file = format!("tenant-{customer_id}.db");
        let now = now();

        let tx = self.conn.transaction()?;
        tx.execute(
            "INSERT INTO customers(id, name, created_at) VALUES (?1, ?2, ?3)",
            params![customer_id.to_string(), name, now],
        )?;
        tx.execute(
            "INSERT INTO tenants(customer_id, db_file, status, created_at) VALUES (?1, ?2, ?3, ?4)",
            params![
                customer_id.to_string(),
                db_file,
                TenantStatus::Provisioning.as_str(),
                now
            ],
        )?;
        let token = insert_token(&tx, customer_id, "initial")?;
        audit(&tx, Some(customer_id), "customer.created", Some(name))?;
        tx.commit()?;

        Ok((
            TenantInfo {
                customer_id,
                db_file,
                status: TenantStatus::Provisioning,
            },
            token,
        ))
    }

    pub fn mark_active(&mut self, customer_id: Uuid, schema_version: i64) -> Result<()> {
        let tx = self.conn.transaction()?;
        let n = tx.execute(
            "UPDATE tenants SET status = ?2, schema_version = ?3 WHERE customer_id = ?1",
            params![
                customer_id.to_string(),
                TenantStatus::Active.as_str(),
                schema_version
            ],
        )?;
        if n == 0 {
            return Err(ControlError::NotFound(format!("tenant {customer_id}")));
        }
        audit(&tx, Some(customer_id), "tenant.activated", None)?;
        tx.commit()?;
        Ok(())
    }

    pub fn issue_token(&mut self, customer_id: Uuid, label: &str) -> Result<IssuedToken> {
        let tx = self.conn.transaction()?;
        let token = insert_token(&tx, customer_id, label)?;
        audit(&tx, Some(customer_id), "token.issued", Some(label))?;
        tx.commit()?;
        Ok(token)
    }

    pub fn revoke_token(&mut self, token_id: Uuid) -> Result<()> {
        let tx = self.conn.transaction()?;
        let customer: Option<String> = tx
            .query_row(
                "SELECT customer_id FROM api_tokens WHERE id = ?1 AND revoked_at IS NULL",
                params![token_id.to_string()],
                |r| r.get(0),
            )
            .optional()?;
        let customer =
            customer.ok_or_else(|| ControlError::NotFound(format!("token {token_id}")))?;
        tx.execute(
            "UPDATE api_tokens SET revoked_at = ?2 WHERE id = ?1",
            params![token_id.to_string(), now()],
        )?;
        audit(
            &tx,
            Some(parse(&customer)?),
            "token.revoked",
            Some(&token_id.to_string()),
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Returns the principal for a valid, unrevoked token.
    pub fn authenticate(&self, plaintext: &str) -> Result<Option<Principal>> {
        let row: Option<(String, String)> = self
            .conn
            .query_row(
                "SELECT id, customer_id FROM api_tokens
                 WHERE token_hash = ?1 AND revoked_at IS NULL",
                params![hash_token(plaintext)],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        row.map(|(token_id, customer_id)| {
            Ok(Principal {
                customer_id: parse(&customer_id)?,
                token_id: parse(&token_id)?,
            })
        })
        .transpose()
    }

    pub fn tenant(&self, customer_id: Uuid) -> Result<TenantInfo> {
        let (db_file, status): (String, String) = self
            .conn
            .query_row(
                "SELECT db_file, status FROM tenants WHERE customer_id = ?1",
                params![customer_id.to_string()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?
            .ok_or_else(|| ControlError::NotFound(format!("tenant {customer_id}")))?;
        Ok(TenantInfo {
            customer_id,
            db_file,
            status: TenantStatus::parse(&status)?,
        })
    }
}

fn insert_token(conn: &Connection, customer_id: Uuid, label: &str) -> Result<IssuedToken> {
    let token_id = Uuid::now_v7();
    let plaintext = format!("mlh_{}", hex::encode(rand::random::<[u8; 32]>()));
    conn.execute(
        "INSERT INTO api_tokens(id, token_hash, customer_id, label, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            token_id.to_string(),
            hash_token(&plaintext),
            customer_id.to_string(),
            label,
            now()
        ],
    )?;
    Ok(IssuedToken {
        token_id,
        plaintext,
    })
}

fn audit(
    conn: &Connection,
    customer_id: Option<Uuid>,
    action: &str,
    detail: Option<&str>,
) -> Result<()> {
    conn.execute(
        "INSERT INTO audit_log(at, customer_id, action, detail) VALUES (?1, ?2, ?3, ?4)",
        params![now(), customer_id.map(|c| c.to_string()), action, detail],
    )?;
    Ok(())
}

/// Tokens are 256-bit random values, so a fast hash is sufficient (no need for
/// a password KDF); only the hash is stored.
fn hash_token(plaintext: &str) -> String {
    hex::encode(Sha256::digest(plaintext.as_bytes()))
}

fn now() -> String {
    OffsetDateTime::now_utc()
        .format(&Rfc3339)
        .expect("RFC 3339 formatting of the current time cannot fail")
}

fn parse(s: &str) -> Result<Uuid> {
    Uuid::parse_str(s).map_err(|e| ControlError::Invalid(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_lifecycle() {
        let mut cp = ControlPlane::open_in_memory().unwrap();
        let (tenant, token) = cp.create_customer("Ada").unwrap();
        assert_eq!(tenant.status, TenantStatus::Provisioning);

        let p = cp.authenticate(&token.plaintext).unwrap().unwrap();
        assert_eq!(p.customer_id, tenant.customer_id);
        assert!(cp.authenticate("mlh_nope").unwrap().is_none());

        cp.mark_active(tenant.customer_id, 1).unwrap();
        assert_eq!(
            cp.tenant(tenant.customer_id).unwrap().status,
            TenantStatus::Active
        );

        cp.revoke_token(token.token_id).unwrap();
        assert!(cp.authenticate(&token.plaintext).unwrap().is_none());
    }

    #[test]
    fn audit_log_is_append_only() {
        let mut cp = ControlPlane::open_in_memory().unwrap();
        cp.create_customer("Ada").unwrap();
        assert!(cp.conn.execute("DELETE FROM audit_log", []).is_err());
    }
}
