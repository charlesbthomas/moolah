use std::path::Path;

use moolah_api::{
    Command, CommandEnvelope, CommandResponse, EventRecord, Query, QueryResponse, StreamMessage,
};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use uuid::Uuid;

use crate::{
    CoreError, EVENT_VERSION, Event, Result, projection, query,
    schema::{self},
};

/// One customer's budget: a single SQLite file and the only writer to it.
///
/// `Tenant` is deliberately `!Sync`-friendly and synchronous: the host decides
/// threading (the server wraps it in a mutex and calls it from
/// `spawn_blocking`), which gives one serialized writer per tenant.
pub struct Tenant {
    conn: Connection,
    db_id: Uuid,
}

/// The outcome of a command: the response for the caller, plus an
/// invalidation message to broadcast (absent for idempotent replays).
#[derive(Debug, Clone)]
pub struct Applied {
    pub response: CommandResponse,
    pub stream: Option<StreamMessage>,
}

impl Tenant {
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        Self::init(Connection::open(path)?)
    }

    pub fn open_in_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(mut conn: Connection) -> Result<Self> {
        schema::configure(&conn)?;
        let (_, db_id) = schema::migrate(&mut conn)?;
        Ok(Self { conn, db_id })
    }

    /// Stable random id for this database, used to verify restores.
    pub fn db_id(&self) -> Uuid {
        self.db_id
    }

    /// Highest event sequence number, or 0 for an empty log.
    pub fn head_seq(&self) -> Result<i64> {
        Ok(self
            .conn
            .query_row("SELECT COALESCE(MAX(seq), 0) FROM events", [], |r| r.get(0))?)
    }

    /// Validates a command, appends its event and updates projections, all in
    /// one transaction. Replaying an envelope with a used idempotency key
    /// returns the original result without writing anything.
    pub fn execute(&mut self, envelope: CommandEnvelope) -> Result<Applied> {
        let key = envelope.idempotency_key.to_string();
        let tx = self.conn.transaction()?;

        let existing = tx
            .query_row(
                "SELECT seq, event_id, aggregate_id FROM events WHERE idempotency_key = ?1",
                params![key],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                    ))
                },
            )
            .optional()?;
        if let Some((seq, event_id, aggregate_id)) = existing {
            return Ok(Applied {
                response: CommandResponse {
                    seq,
                    event_id: parse_uuid(&event_id)?,
                    entity_id: parse_uuid(&aggregate_id)?,
                    duplicate: true,
                },
                stream: None,
            });
        }

        let event = decide(&tx, envelope.command)?;
        let source = envelope.source.unwrap_or_else(|| "api".to_string());
        let (seq, event_id) = append(&tx, &event, &source, Some(&key))?;
        projection::apply(&tx, seq, &event)?;
        tx.commit()?;

        Ok(Applied {
            response: CommandResponse {
                seq,
                event_id,
                entity_id: event.aggregate_id(),
                duplicate: false,
            },
            stream: Some(StreamMessage {
                seq,
                event_type: event.type_name().to_string(),
                affected: event.affected(),
            }),
        })
    }

    pub fn query(&self, q: Query) -> Result<QueryResponse> {
        // Read the seq and the result in one snapshot so they agree.
        let tx = self.conn.unchecked_transaction()?;
        let seq = tx.query_row("SELECT COALESCE(MAX(seq), 0) FROM events", [], |r| r.get(0))?;
        let result = query::run(&tx, q)?;
        tx.finish()?;
        Ok(QueryResponse { seq, result })
    }

    /// Raw events with `seq > after`, oldest first.
    pub fn events_after(&self, after: i64, limit: u32) -> Result<Vec<EventRecord>> {
        let mut stmt = self.conn.prepare(
            "SELECT seq, event_id, recorded_at, type, version, aggregate_id, source, payload
             FROM events WHERE seq > ?1 ORDER BY seq LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![after, limit], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, i64>(4)?,
                r.get::<_, String>(5)?,
                r.get::<_, String>(6)?,
                r.get::<_, String>(7)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (seq, event_id, recorded_at, event_type, version, aggregate_id, source, payload) =
                row?;
            out.push(EventRecord {
                seq,
                event_id: parse_uuid(&event_id)?,
                recorded_at,
                event_type,
                version,
                aggregate_id: parse_uuid(&aggregate_id)?,
                source,
                payload: serde_json::from_str(&payload)?,
            });
        }
        Ok(out)
    }

    /// Drops every projection and replays the full event log. Use after fixing
    /// a projection bug or adding a new read model.
    pub fn rebuild_projections(&mut self) -> Result<()> {
        let tx = self.conn.transaction()?;
        for table in projection::PROJECTION_TABLES {
            tx.execute(&format!("DELETE FROM {table}"), [])?;
        }
        {
            let mut stmt = tx.prepare("SELECT seq, version, payload FROM events ORDER BY seq")?;
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                let seq: i64 = row.get(0)?;
                let version: i64 = row.get(1)?;
                let payload: String = row.get(2)?;
                projection::apply(&tx, seq, &Event::decode(version, &payload)?)?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Writes a consistent copy of the database to `dest` (safe while live).
    /// This is the building block for snapshot backups / "cloud saves".
    pub fn snapshot_to(&self, dest: impl AsRef<Path>) -> Result<()> {
        let dest = dest.as_ref().to_string_lossy().to_string();
        self.conn.execute("VACUUM INTO ?1", params![dest])?;
        Ok(())
    }
}

/// Turns a command into an event, checking it against current state.
fn decide(tx: &Transaction<'_>, command: Command) -> Result<Event> {
    Ok(match command {
        Command::OpenAccount { name, kind } => Event::AccountOpened {
            account_id: Uuid::now_v7(),
            name: non_empty("name", name)?,
            kind,
        },
        Command::CreateCategory { name, group } => Event::CategoryCreated {
            category_id: Uuid::now_v7(),
            name: non_empty("name", name)?,
            group: non_empty("group", group)?,
        },
        Command::RecordTransaction {
            account_id,
            date,
            payee,
            amount_cents,
            memo,
            category_id,
        } => {
            require(tx, "accounts", account_id)?;
            if let Some(c) = category_id {
                require(tx, "categories", c)?;
            }
            Event::TransactionRecorded {
                transaction_id: Uuid::now_v7(),
                account_id,
                date: valid_date(date)?,
                payee: non_empty("payee", payee)?,
                amount_cents,
                memo: memo.filter(|m| !m.trim().is_empty()),
                category_id,
            }
        }
        Command::CategorizeTransaction {
            transaction_id,
            category_id,
        } => {
            require(tx, "transactions", transaction_id)?;
            if let Some(c) = category_id {
                require(tx, "categories", c)?;
            }
            Event::TransactionCategorized {
                transaction_id,
                category_id,
            }
        }
        Command::VoidTransaction { transaction_id } => {
            require(tx, "transactions", transaction_id)?;
            Event::TransactionVoided { transaction_id }
        }
        Command::AssignFunds {
            category_id,
            month,
            amount_cents,
        } => {
            require(tx, "categories", category_id)?;
            Event::FundsAssigned {
                category_id,
                month: valid_month(month)?,
                amount_cents,
            }
        }
    })
}

fn append(
    tx: &Transaction<'_>,
    event: &Event,
    source: &str,
    idempotency_key: Option<&str>,
) -> Result<(i64, Uuid)> {
    let event_id = Uuid::now_v7();
    let recorded_at = OffsetDateTime::now_utc()
        .format(&Rfc3339)
        .map_err(|e| CoreError::Invalid(e.to_string()))?;
    tx.execute(
        "INSERT INTO events
           (event_id, recorded_at, type, version, aggregate_id, source, idempotency_key, payload)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![
            event_id.to_string(),
            recorded_at,
            event.type_name(),
            EVENT_VERSION,
            event.aggregate_id().to_string(),
            source,
            idempotency_key,
            event.encode()?,
        ],
    )?;
    Ok((tx.last_insert_rowid(), event_id))
}

fn require(tx: &Transaction<'_>, table: &str, id: Uuid) -> Result<()> {
    let found: bool = tx.query_row(
        &format!("SELECT EXISTS(SELECT 1 FROM {table} WHERE id = ?1)"),
        params![id.to_string()],
        |r| r.get(0),
    )?;
    if found {
        Ok(())
    } else {
        Err(CoreError::NotFound(format!("{table} {id}")))
    }
}

fn non_empty(field: &str, value: String) -> Result<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        Err(CoreError::Invalid(format!("{field} must not be empty")))
    } else {
        Ok(trimmed.to_string())
    }
}

fn valid_date(date: String) -> Result<String> {
    let fmt = time::macros::format_description!("[year]-[month]-[day]");
    time::Date::parse(&date, &fmt)
        .map_err(|_| CoreError::Invalid(format!("date must be YYYY-MM-DD, got {date:?}")))?;
    Ok(date)
}

fn valid_month(month: String) -> Result<String> {
    valid_date(format!("{month}-01"))
        .map_err(|_| CoreError::Invalid(format!("month must be YYYY-MM, got {month:?}")))?;
    Ok(month)
}

pub(crate) fn parse_uuid(s: &str) -> Result<Uuid> {
    Uuid::parse_str(s).map_err(|e| CoreError::Invalid(format!("bad uuid {s:?}: {e}")))
}
