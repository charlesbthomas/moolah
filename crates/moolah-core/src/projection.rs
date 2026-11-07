//! Folds events into the read-model tables. Must be deterministic: replaying
//! the full log into empty tables has to reproduce the live state exactly.

use rusqlite::{Connection, params};

use crate::{Event, Result};

pub(crate) const PROJECTION_TABLES: &[&str] =
    &["accounts", "categories", "transactions", "allocations"];

pub(crate) fn apply(conn: &Connection, seq: i64, event: &Event) -> Result<()> {
    match event {
        Event::AccountOpened {
            account_id,
            name,
            kind,
        } => {
            conn.execute(
                "INSERT INTO accounts(id, name, kind, opened_seq) VALUES (?1, ?2, ?3, ?4)",
                params![account_id.to_string(), name, kind.as_str(), seq],
            )?;
        }
        Event::CategoryCreated {
            category_id,
            name,
            group,
        } => {
            conn.execute(
                "INSERT INTO categories(id, name, group_name) VALUES (?1, ?2, ?3)",
                params![category_id.to_string(), name, group],
            )?;
        }
        Event::TransactionRecorded {
            transaction_id,
            account_id,
            date,
            payee,
            amount_cents,
            memo,
            category_id,
        } => {
            conn.execute(
                "INSERT INTO transactions
                   (id, account_id, date, payee, memo, amount_cents, category_id, recorded_seq)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    transaction_id.to_string(),
                    account_id.to_string(),
                    date,
                    payee,
                    memo,
                    amount_cents,
                    category_id.map(|c| c.to_string()),
                    seq
                ],
            )?;
        }
        Event::TransactionCategorized {
            transaction_id,
            category_id,
        } => {
            conn.execute(
                "UPDATE transactions SET category_id = ?2 WHERE id = ?1",
                params![
                    transaction_id.to_string(),
                    category_id.map(|c| c.to_string())
                ],
            )?;
        }
        Event::TransactionVoided { transaction_id } => {
            conn.execute(
                "UPDATE transactions SET voided = 1 WHERE id = ?1",
                params![transaction_id.to_string()],
            )?;
        }
        Event::FundsAssigned {
            category_id,
            month,
            amount_cents,
        } => {
            conn.execute(
                "INSERT INTO allocations(category_id, month, amount_cents) VALUES (?1, ?2, ?3)
                 ON CONFLICT(category_id, month) DO UPDATE SET amount_cents = excluded.amount_cents",
                params![category_id.to_string(), month, amount_cents],
            )?;
        }
    }
    Ok(())
}
