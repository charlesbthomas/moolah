use moolah_api::{
    AccountKind, AccountSummary, BudgetMonthView, Category, CategoryBudget, Query, QueryResult,
    TransactionRow,
};
use rusqlite::{Connection, params};
use uuid::Uuid;

use crate::{CoreError, Result, tenant::parse_uuid};

pub(crate) fn run(conn: &Connection, q: Query) -> Result<QueryResult> {
    Ok(match q {
        Query::Accounts => QueryResult::Accounts(accounts(conn)?),
        Query::AccountRegister { account_id } => {
            QueryResult::AccountRegister(register(conn, account_id)?)
        }
        Query::Categories => QueryResult::Categories(categories(conn)?),
        Query::BudgetMonth { month } => QueryResult::BudgetMonth(budget_month(conn, month)?),
    })
}

fn accounts(conn: &Connection) -> Result<Vec<AccountSummary>> {
    let mut stmt = conn.prepare(
        "SELECT a.id, a.name, a.kind,
                COALESCE(SUM(CASE WHEN t.voided = 0 THEN t.amount_cents END), 0)
         FROM accounts a LEFT JOIN transactions t ON t.account_id = a.id
         GROUP BY a.id ORDER BY a.opened_seq",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, i64>(3)?,
        ))
    })?;
    rows.map(|row| {
        let (id, name, kind, balance_cents) = row?;
        Ok(AccountSummary {
            id: parse_uuid(&id)?,
            name,
            kind: AccountKind::parse(&kind)
                .ok_or_else(|| CoreError::Invalid(format!("unknown account kind {kind}")))?,
            balance_cents,
        })
    })
    .collect()
}

fn register(conn: &Connection, account_id: Uuid) -> Result<Vec<TransactionRow>> {
    let mut stmt = conn.prepare(
        "SELECT t.id, t.account_id, t.date, t.payee, t.memo, t.amount_cents,
                t.category_id, c.name, t.voided
         FROM transactions t LEFT JOIN categories c ON c.id = t.category_id
         WHERE t.account_id = ?1
         ORDER BY t.date DESC, t.recorded_seq DESC",
    )?;
    let rows = stmt.query_map(params![account_id.to_string()], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, Option<String>>(4)?,
            r.get::<_, i64>(5)?,
            r.get::<_, Option<String>>(6)?,
            r.get::<_, Option<String>>(7)?,
            r.get::<_, bool>(8)?,
        ))
    })?;
    rows.map(|row| {
        let (id, account_id, date, payee, memo, amount_cents, category_id, category_name, voided) =
            row?;
        Ok(TransactionRow {
            id: parse_uuid(&id)?,
            account_id: parse_uuid(&account_id)?,
            date,
            payee,
            memo,
            amount_cents,
            category_id: category_id.as_deref().map(parse_uuid).transpose()?,
            category_name,
            voided,
        })
    })
    .collect()
}

fn categories(conn: &Connection) -> Result<Vec<Category>> {
    let mut stmt =
        conn.prepare("SELECT id, name, group_name FROM categories ORDER BY group_name, name")?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
        ))
    })?;
    rows.map(|row| {
        let (id, name, group) = row?;
        Ok(Category {
            id: parse_uuid(&id)?,
            name,
            group,
        })
    })
    .collect()
}

/// Simple envelope math with rollover. Overspending rules, credit-card
/// payment categories and income-for-next-month are left for later.
fn budget_month(conn: &Connection, month: String) -> Result<BudgetMonthView> {
    let mut stmt = conn.prepare(
        "SELECT c.id, c.name, c.group_name,
           COALESCE((SELECT amount_cents FROM allocations
                     WHERE category_id = c.id AND month = ?1), 0),
           COALESCE((SELECT SUM(amount_cents) FROM transactions
                     WHERE category_id = c.id AND voided = 0
                       AND substr(date, 1, 7) = ?1), 0),
           COALESCE((SELECT SUM(amount_cents) FROM allocations
                     WHERE category_id = c.id AND month <= ?1), 0)
           + COALESCE((SELECT SUM(amount_cents) FROM transactions
                     WHERE category_id = c.id AND voided = 0
                       AND substr(date, 1, 7) <= ?1), 0)
         FROM categories c ORDER BY c.group_name, c.name",
    )?;
    let rows = stmt.query_map(params![month], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, i64>(3)?,
            r.get::<_, i64>(4)?,
            r.get::<_, i64>(5)?,
        ))
    })?;
    let categories = rows
        .map(|row| {
            let (id, name, group, assigned_cents, activity_cents, available_cents) = row?;
            Ok(CategoryBudget {
                id: parse_uuid(&id)?,
                name,
                group,
                assigned_cents,
                activity_cents,
                available_cents,
            })
        })
        .collect::<Result<Vec<_>>>()?;

    let ready_to_assign_cents: i64 = conn.query_row(
        "SELECT
           COALESCE((SELECT SUM(amount_cents) FROM transactions
                     WHERE category_id IS NULL AND voided = 0 AND amount_cents > 0
                       AND substr(date, 1, 7) <= ?1), 0)
           - COALESCE((SELECT SUM(amount_cents) FROM allocations WHERE month <= ?1), 0)",
        params![month],
        |r| r.get(0),
    )?;

    Ok(BudgetMonthView {
        month,
        ready_to_assign_cents,
        categories,
    })
}
