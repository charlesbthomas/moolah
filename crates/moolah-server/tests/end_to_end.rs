//! Boots the real server on an ephemeral port and drives it through
//! `moolah-client`. These double as conformance tests for future clients.

use std::time::Duration;

use moolah_api::{AccountKind, Command, CommandEnvelope, ErrorCode};
use moolah_client::{ClientError, Live, MoolahClient};
use moolah_server::{AppState, provision, router};

struct TestServer {
    base: String,
    state: AppState,
    _dir: tempfile::TempDir,
}

async fn start() -> TestServer {
    let dir = tempfile::tempdir().unwrap();
    let state = AppState::open(dir.path()).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = router(state.clone());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    TestServer {
        base: format!("http://{addr}"),
        state,
        _dir: dir,
    }
}

fn customer(s: &TestServer, name: &str, demo: bool) -> MoolahClient {
    let p = provision::create_customer(&s.state, name, demo).unwrap();
    MoolahClient::new(&s.base, p.token.plaintext).with_source("test")
}

#[tokio::test]
async fn command_query_round_trip() {
    let s = start().await;
    let c = customer(&s, "Ada", false);

    let acct = c
        .execute(Command::OpenAccount {
            name: "Checking".into(),
            kind: AccountKind::Checking,
        })
        .await
        .unwrap();
    c.execute(Command::RecordTransaction {
        account_id: acct.entity_id,
        date: "2026-11-07".into(),
        payee: "Coffee".into(),
        amount_cents: -450,
        memo: None,
        category_id: None,
    })
    .await
    .unwrap();

    let (seq, accounts) = c.accounts().await.unwrap();
    assert_eq!(seq, 2);
    assert_eq!(accounts[0].balance_cents, -450);

    let events = c.events_after(0, 100).await.unwrap();
    assert_eq!(events.len(), 2);
    assert!(events.iter().all(|e| e.source == "test"));
}

#[tokio::test]
async fn retries_are_idempotent_over_http() {
    let s = start().await;
    let c = customer(&s, "Ada", false);
    let env = CommandEnvelope::new(Command::OpenAccount {
        name: "Cash".into(),
        kind: AccountKind::Cash,
    });
    let a = c.execute_envelope(env.clone()).await.unwrap();
    let b = c.execute_envelope(env).await.unwrap();
    assert!(b.duplicate);
    assert_eq!(a.entity_id, b.entity_id);
    assert_eq!(c.accounts().await.unwrap().1.len(), 1);
}

#[tokio::test]
async fn caller_keyed_retries_are_idempotent_and_tagged() {
    let s = start().await;
    let c = customer(&s, "Ada", false);
    let key = uuid::Uuid::new_v4();
    let cmd = Command::CreateCategory {
        name: "Groceries".into(),
        group: "Everyday".into(),
    };
    let a = c.execute_with_key(key, cmd.clone()).await.unwrap();
    let b = c.execute_with_key(key, cmd).await.unwrap();
    assert!(!a.duplicate);
    assert!(b.duplicate);
    assert_eq!(a.entity_id, b.entity_id);

    let (_, cats) = c.categories().await.unwrap();
    assert_eq!(cats.len(), 1);
    assert_eq!(cats[0].id, a.entity_id);
    assert_eq!(cats[0].group, "Everyday");

    let events = c.events_after(0, 100).await.unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].source, "test");
}

#[tokio::test]
async fn tenants_are_isolated_and_auth_is_required() {
    let s = start().await;
    let ada = customer(&s, "Ada", true);
    let bob = customer(&s, "Bob", false);

    assert!(!ada.accounts().await.unwrap().1.is_empty());
    assert!(bob.accounts().await.unwrap().1.is_empty());

    let anon = MoolahClient::new(&s.base, "mlh_wrong");
    match anon.accounts().await {
        Err(ClientError::Api { error, .. }) => assert_eq!(error.code, ErrorCode::Unauthorized),
        other => panic!("expected unauthorized, got {other:?}"),
    }
}

#[tokio::test]
async fn validation_errors_are_typed() {
    let s = start().await;
    let c = customer(&s, "Ada", false);
    let err = c
        .execute(Command::CreateCategory {
            name: "  ".into(),
            group: "x".into(),
        })
        .await
        .unwrap_err();
    match err {
        ClientError::Api { error, .. } => assert_eq!(error.code, ErrorCode::Invalid),
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn event_stream_pushes_invalidations() {
    let s = start().await;
    let c = customer(&s, "Ada", false);
    let mut live = c.subscribe().await.unwrap();

    c.execute(Command::OpenAccount {
        name: "Savings".into(),
        kind: AccountKind::Savings,
    })
    .await
    .unwrap();

    let msg = tokio::time::timeout(Duration::from_secs(5), live.recv())
        .await
        .expect("stream timed out")
        .expect("stream closed");
    match msg {
        Live::Invalidate(m) => {
            assert_eq!(m.seq, 1);
            assert_eq!(m.event_type, "account_opened");
            assert!(m.affected.contains(&"accounts".to_string()));
        }
        Live::Resync => panic!("unexpected resync"),
    }
}
