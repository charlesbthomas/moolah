//! The Moolah client/server contract.
//!
//! Every client (TUI, web, mobile) and the server compile against these types,
//! so the wire format is defined exactly once. Money is always integer cents
//! (`i64`); dates are `YYYY-MM-DD` strings and budget months are `YYYY-MM`.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub const API_VERSION: &str = "v1";

/// Global position in a tenant's event log. Every response carries the `seq`
/// it was computed at, so clients can tell whether the event stream has moved on.
pub type Seq = i64;

// ---------------------------------------------------------------------------
// Commands (writes)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Command {
    OpenAccount {
        name: String,
        kind: AccountKind,
    },
    CreateCategory {
        name: String,
        group: String,
    },
    RecordTransaction {
        account_id: Uuid,
        date: String,
        payee: String,
        /// Negative = outflow, positive = inflow.
        amount_cents: i64,
        #[serde(default)]
        memo: Option<String>,
        #[serde(default)]
        category_id: Option<Uuid>,
    },
    CategorizeTransaction {
        transaction_id: Uuid,
        category_id: Option<Uuid>,
    },
    VoidTransaction {
        transaction_id: Uuid,
    },
    /// Sets (not adds to) the amount assigned to a category for a month.
    AssignFunds {
        category_id: Uuid,
        month: String,
        amount_cents: i64,
    },
}

/// A command plus a client-generated idempotency key. Retrying the same
/// envelope is always safe: the server returns the original result.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CommandEnvelope {
    pub idempotency_key: Uuid,
    /// Free-form origin for the audit trail, e.g. "tui", "ios", "sync:simplefin".
    #[serde(default)]
    pub source: Option<String>,
    pub command: Command,
}

impl CommandEnvelope {
    pub fn new(command: Command) -> Self {
        Self {
            idempotency_key: Uuid::new_v4(),
            source: None,
            command,
        }
    }

    pub fn with_source(mut self, source: impl Into<String>) -> Self {
        self.source = Some(source.into());
        self
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CommandResponse {
    pub seq: Seq,
    pub event_id: Uuid,
    /// The id of the entity the command created or acted on.
    pub entity_id: Uuid,
    /// True when this idempotency key had already been applied.
    pub duplicate: bool,
}

// ---------------------------------------------------------------------------
// Queries (reads) — coarse and screen-shaped, one round trip per screen
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Query {
    Accounts,
    AccountRegister { account_id: Uuid },
    Categories,
    BudgetMonth { month: String },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QueryResponse {
    pub seq: Seq,
    pub result: QueryResult,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
pub enum QueryResult {
    Accounts(Vec<AccountSummary>),
    AccountRegister(Vec<TransactionRow>),
    Categories(Vec<Category>),
    BudgetMonth(BudgetMonthView),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccountKind {
    Checking,
    Savings,
    CreditCard,
    Cash,
}

impl AccountKind {
    pub fn as_str(self) -> &'static str {
        match self {
            AccountKind::Checking => "checking",
            AccountKind::Savings => "savings",
            AccountKind::CreditCard => "credit_card",
            AccountKind::Cash => "cash",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "checking" => AccountKind::Checking,
            "savings" => AccountKind::Savings,
            "credit_card" => AccountKind::CreditCard,
            "cash" => AccountKind::Cash,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AccountSummary {
    pub id: Uuid,
    pub name: String,
    pub kind: AccountKind,
    pub balance_cents: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TransactionRow {
    pub id: Uuid,
    pub account_id: Uuid,
    pub date: String,
    pub payee: String,
    pub memo: Option<String>,
    pub amount_cents: i64,
    pub category_id: Option<Uuid>,
    pub category_name: Option<String>,
    pub voided: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Category {
    pub id: Uuid,
    pub name: String,
    pub group: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BudgetMonthView {
    pub month: String,
    /// Uncategorized inflows to date minus everything assigned to date.
    pub ready_to_assign_cents: i64,
    pub categories: Vec<CategoryBudget>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CategoryBudget {
    pub id: Uuid,
    pub name: String,
    pub group: String,
    /// Assigned in this month.
    pub assigned_cents: i64,
    /// Net transaction activity in this month.
    pub activity_cents: i64,
    /// Rolled-over balance: all assignments + all activity through this month.
    pub available_cents: i64,
}

// ---------------------------------------------------------------------------
// Event log access
// ---------------------------------------------------------------------------

/// A raw entry from the append-only log, for catch-up and audit.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EventRecord {
    pub seq: Seq,
    pub event_id: Uuid,
    pub recorded_at: String,
    #[serde(rename = "type")]
    pub event_type: String,
    pub version: i64,
    pub aggregate_id: Uuid,
    pub source: String,
    pub payload: serde_json::Value,
}

/// Lightweight invalidation pushed over `/v1/events/stream`. Clients re-query
/// the screens whose keys appear in `affected`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StreamMessage {
    pub seq: Seq,
    pub event_type: String,
    pub affected: Vec<String>,
}

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    Unauthorized,
    NotFound,
    Invalid,
    Internal,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ApiError {
    pub code: ErrorCode,
    pub message: String,
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?}: {}", self.code, self.message)
    }
}

impl std::error::Error for ApiError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_wire_format_is_tagged() {
        let json = serde_json::to_value(Command::CreateCategory {
            name: "Groceries".into(),
            group: "Everyday".into(),
        })
        .unwrap();
        assert_eq!(json["type"], "create_category");
    }
}
