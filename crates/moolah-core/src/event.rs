use moolah_api::AccountKind;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Current version written for every event type. When an event's shape changes,
/// bump this, keep reading old versions, and upcast them in [`Event::decode`].
pub const EVENT_VERSION: i64 = 1;

/// Domain events. These are facts about the past and are never edited; a
/// correction is a new event. Adding a variant forces every projection `match`
/// to handle it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
pub enum Event {
    AccountOpened {
        account_id: Uuid,
        name: String,
        kind: AccountKind,
    },
    CategoryCreated {
        category_id: Uuid,
        name: String,
        group: String,
    },
    TransactionRecorded {
        transaction_id: Uuid,
        account_id: Uuid,
        date: String,
        payee: String,
        amount_cents: i64,
        memo: Option<String>,
        category_id: Option<Uuid>,
    },
    TransactionCategorized {
        transaction_id: Uuid,
        category_id: Option<Uuid>,
    },
    TransactionVoided {
        transaction_id: Uuid,
    },
    FundsAssigned {
        category_id: Uuid,
        month: String,
        amount_cents: i64,
    },
}

impl Event {
    pub fn type_name(&self) -> &'static str {
        match self {
            Event::AccountOpened { .. } => "account_opened",
            Event::CategoryCreated { .. } => "category_created",
            Event::TransactionRecorded { .. } => "transaction_recorded",
            Event::TransactionCategorized { .. } => "transaction_categorized",
            Event::TransactionVoided { .. } => "transaction_voided",
            Event::FundsAssigned { .. } => "funds_assigned",
        }
    }

    /// The entity this event belongs to.
    pub fn aggregate_id(&self) -> Uuid {
        match self {
            Event::AccountOpened { account_id, .. } => *account_id,
            Event::CategoryCreated { category_id, .. } => *category_id,
            Event::TransactionRecorded { transaction_id, .. }
            | Event::TransactionCategorized { transaction_id, .. }
            | Event::TransactionVoided { transaction_id } => *transaction_id,
            Event::FundsAssigned { category_id, .. } => *category_id,
        }
    }

    /// Screen keys a client should refresh after this event. Coarse on purpose.
    pub fn affected(&self) -> Vec<String> {
        match self {
            Event::AccountOpened { .. } => vec!["accounts".into()],
            Event::CategoryCreated { .. } => vec!["categories".into(), "budget".into()],
            Event::TransactionRecorded { account_id, .. } => vec![
                "accounts".into(),
                format!("register:{account_id}"),
                "budget".into(),
            ],
            Event::TransactionCategorized { .. } | Event::TransactionVoided { .. } => {
                vec!["accounts".into(), "register".into(), "budget".into()]
            }
            Event::FundsAssigned { month, .. } => vec![format!("budget:{month}")],
        }
    }

    pub fn encode(&self) -> serde_json::Result<String> {
        serde_json::to_string(self)
    }

    /// Decodes a stored payload, upcasting older versions as needed.
    pub fn decode(_version: i64, payload: &str) -> serde_json::Result<Event> {
        // Only v1 exists. When v2 arrives, match on `version` here and
        // transform the old JSON before deserializing.
        serde_json::from_str(payload)
    }
}
