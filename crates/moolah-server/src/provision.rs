//! Customer provisioning, ordered so a crash never leaves a half-created
//! tenant marked active: registry row (`provisioning`) → tenant DB → `active`.

use moolah_api::{AccountKind, Command, CommandEnvelope};
use moolah_control::{IssuedToken, TenantInfo};
use moolah_core::{SCHEMA_VERSION, Tenant};

use crate::AppState;

pub struct Provisioned {
    pub tenant: TenantInfo,
    pub token: IssuedToken,
}

pub fn create_customer(state: &AppState, name: &str, demo: bool) -> anyhow::Result<Provisioned> {
    let (tenant, token) = state
        .control
        .lock()
        .expect("control plane poisoned")
        .create_customer(name)?;

    let mut db = Tenant::open(state.tenants.path_for(&tenant.db_file))?;
    if demo {
        seed_demo(&mut db)?;
    }
    drop(db);

    state
        .control
        .lock()
        .expect("control plane poisoned")
        .mark_active(tenant.customer_id, SCHEMA_VERSION)?;

    Ok(Provisioned { tenant, token })
}

/// A small, realistic month of data so the TUI has something to show.
pub fn seed_demo(t: &mut Tenant) -> anyhow::Result<()> {
    let mut run = |c: Command| -> anyhow::Result<uuid::Uuid> {
        Ok(t.execute(CommandEnvelope::new(c).with_source("demo"))?
            .response
            .entity_id)
    };

    let checking = run(Command::OpenAccount {
        name: "Checking".into(),
        kind: AccountKind::Checking,
    })?;
    let card = run(Command::OpenAccount {
        name: "Visa".into(),
        kind: AccountKind::CreditCard,
    })?;

    let mut cat = |name: &str, group: &str| {
        run(Command::CreateCategory {
            name: name.into(),
            group: group.into(),
        })
    };
    let rent = cat("Rent", "Bills")?;
    let utilities = cat("Utilities", "Bills")?;
    let groceries = cat("Groceries", "Everyday")?;
    let dining = cat("Dining Out", "Everyday")?;
    let fun = cat("Fun Money", "Wants")?;

    let txns: &[(uuid::Uuid, &str, &str, i64, Option<uuid::Uuid>)] = &[
        (checking, "2026-11-01", "Employer Payroll", 420_000, None),
        (checking, "2026-11-01", "Landlord", -165_000, Some(rent)),
        (
            checking,
            "2026-11-03",
            "City Power & Light",
            -8_742,
            Some(utilities),
        ),
        (card, "2026-11-02", "Corner Market", -6_315, Some(groceries)),
        (card, "2026-11-04", "Taqueria", -2_450, Some(dining)),
        (card, "2026-11-05", "Corner Market", -4_120, Some(groceries)),
        (card, "2026-11-06", "Bookshop", -1_899, None),
    ];

    for &(account_id, date, payee, amount_cents, category_id) in txns {
        run(Command::RecordTransaction {
            account_id,
            date: date.into(),
            payee: payee.into(),
            amount_cents,
            memo: None,
            category_id,
        })?;
    }

    for (category_id, amount_cents) in [
        (rent, 165_000),
        (utilities, 12_000),
        (groceries, 60_000),
        (dining, 15_000),
        (fun, 10_000),
    ] {
        run(Command::AssignFunds {
            category_id,
            month: "2026-11".into(),
            amount_cents,
        })?;
    }

    Ok(())
}
