use moolah_api::{AccountKind, Command, CommandEnvelope, Query, QueryResult};
use moolah_core::Tenant;
use uuid::Uuid;

fn run(t: &mut Tenant, c: Command) -> Uuid {
    t.execute(CommandEnvelope::new(c))
        .unwrap()
        .response
        .entity_id
}

fn budget(t: &Tenant, month: &str) -> moolah_api::BudgetMonthView {
    match t
        .query(Query::BudgetMonth {
            month: month.into(),
        })
        .unwrap()
        .result
    {
        QueryResult::BudgetMonth(v) => v,
        other => panic!("unexpected {other:?}"),
    }
}

fn seed(t: &mut Tenant) -> (Uuid, Uuid) {
    let checking = run(
        t,
        Command::OpenAccount {
            name: "Checking".into(),
            kind: AccountKind::Checking,
        },
    );
    let groceries = run(
        t,
        Command::CreateCategory {
            name: "Groceries".into(),
            group: "Everyday".into(),
        },
    );
    run(
        t,
        Command::RecordTransaction {
            account_id: checking,
            date: "2026-11-01".into(),
            payee: "Employer".into(),
            amount_cents: 300_000,
            memo: None,
            category_id: None,
        },
    );
    run(
        t,
        Command::AssignFunds {
            category_id: groceries,
            month: "2026-11".into(),
            amount_cents: 50_000,
        },
    );
    run(
        t,
        Command::RecordTransaction {
            account_id: checking,
            date: "2026-11-03".into(),
            payee: "Market".into(),
            amount_cents: -12_345,
            memo: Some("weekly shop".into()),
            category_id: Some(groceries),
        },
    );
    (checking, groceries)
}

#[test]
fn budget_math_rolls_over() {
    let mut t = Tenant::open_in_memory().unwrap();
    let (_, groceries) = seed(&mut t);

    let nov = budget(&t, "2026-11");
    assert_eq!(nov.ready_to_assign_cents, 250_000);
    let g = nov.categories.iter().find(|c| c.id == groceries).unwrap();
    assert_eq!(
        (g.assigned_cents, g.activity_cents, g.available_cents),
        (50_000, -12_345, 37_655)
    );

    let dec = budget(&t, "2026-12");
    let g = dec.categories.iter().find(|c| c.id == groceries).unwrap();
    assert_eq!(
        (g.assigned_cents, g.activity_cents, g.available_cents),
        (0, 0, 37_655)
    );
}

#[test]
fn idempotent_retries_do_not_duplicate() {
    let mut t = Tenant::open_in_memory().unwrap();
    let env = CommandEnvelope::new(Command::OpenAccount {
        name: "Cash".into(),
        kind: AccountKind::Cash,
    });
    let first = t.execute(env.clone()).unwrap();
    let second = t.execute(env).unwrap();
    assert!(!first.response.duplicate);
    assert!(second.response.duplicate);
    assert!(second.stream.is_none());
    assert_eq!(first.response.entity_id, second.response.entity_id);
    assert_eq!(t.head_seq().unwrap(), 1);
}

#[test]
fn events_table_is_append_only() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t.db");
    {
        let mut t = Tenant::open(&path).unwrap();
        seed(&mut t);
    }
    let conn = rusqlite::Connection::open(&path).unwrap();
    assert!(conn.execute("UPDATE events SET source = 'x'", []).is_err());
    assert!(conn.execute("DELETE FROM events", []).is_err());
}

#[test]
fn rebuild_reproduces_projections() {
    let mut t = Tenant::open_in_memory().unwrap();
    let (checking, _) = seed(&mut t);
    let before = (
        t.query(Query::Accounts).unwrap(),
        t.query(Query::AccountRegister {
            account_id: checking,
        })
        .unwrap(),
        budget(&t, "2026-11"),
    );
    t.rebuild_projections().unwrap();
    let after = (
        t.query(Query::Accounts).unwrap(),
        t.query(Query::AccountRegister {
            account_id: checking,
        })
        .unwrap(),
        budget(&t, "2026-11"),
    );
    assert_eq!(before, after);
}

#[test]
fn void_removes_from_balance_but_keeps_history() {
    let mut t = Tenant::open_in_memory().unwrap();
    let (checking, _) = seed(&mut t);
    let reg = match t
        .query(Query::AccountRegister {
            account_id: checking,
        })
        .unwrap()
        .result
    {
        QueryResult::AccountRegister(r) => r,
        _ => unreachable!(),
    };
    let market = reg.iter().find(|r| r.payee == "Market").unwrap().id;
    run(
        &mut t,
        Command::VoidTransaction {
            transaction_id: market,
        },
    );

    let accounts = match t.query(Query::Accounts).unwrap().result {
        QueryResult::Accounts(a) => a,
        _ => unreachable!(),
    };
    assert_eq!(accounts[0].balance_cents, 300_000);
    assert_eq!(t.events_after(0, 100).unwrap().len(), 6);
}

#[test]
fn rejects_bad_input() {
    let mut t = Tenant::open_in_memory().unwrap();
    let err = t
        .execute(CommandEnvelope::new(Command::RecordTransaction {
            account_id: Uuid::new_v4(),
            date: "2026-11-01".into(),
            payee: "x".into(),
            amount_cents: 1,
            memo: None,
            category_id: None,
        }))
        .unwrap_err();
    assert!(matches!(err, moolah_core::CoreError::NotFound(_)));
    assert_eq!(t.head_seq().unwrap(), 0);
}

#[test]
fn snapshot_restores_identically() {
    let dir = tempfile::tempdir().unwrap();
    let mut t = Tenant::open(dir.path().join("live.db")).unwrap();
    seed(&mut t);
    let snap = dir.path().join("snap.db");
    t.snapshot_to(&snap).unwrap();
    let restored = Tenant::open(&snap).unwrap();
    assert_eq!(restored.db_id(), t.db_id());
    assert_eq!(restored.head_seq().unwrap(), t.head_seq().unwrap());
}
