use std::{convert::Infallible, time::Duration};

use axum::{
    Json, Router,
    extract::Query as UrlQuery,
    response::sse::{Event as SseEvent, KeepAlive, Sse},
    routing::{get, post},
};
use futures_util::{Stream, StreamExt};
use moolah_api::{CommandEnvelope, CommandResponse, EventRecord, Query, QueryResponse};
use serde::Deserialize;
use tokio_stream::wrappers::BroadcastStream;

use crate::{AppState, auth::Authed, error::HttpError};

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/v1/health", get(health))
        .route("/v1/commands", post(command))
        .route("/v1/queries", post(query))
        .route("/v1/events", get(events))
        .route("/v1/events/stream", get(stream))
        .with_state(state)
}

async fn health() -> &'static str {
    "ok"
}

async fn command(
    Authed { tenant }: Authed,
    Json(envelope): Json<CommandEnvelope>,
) -> Result<Json<CommandResponse>, HttpError> {
    let applied = tokio::task::spawn_blocking({
        let tenant = tenant.clone();
        move || {
            tenant
                .tenant
                .lock()
                .expect("tenant poisoned")
                .execute(envelope)
        }
    })
    .await??;
    if let Some(msg) = applied.stream {
        // No subscribers is fine.
        let _ = tenant.events.send(msg);
    }
    Ok(Json(applied.response))
}

async fn query(
    Authed { tenant }: Authed,
    Json(q): Json<Query>,
) -> Result<Json<QueryResponse>, HttpError> {
    let resp = tokio::task::spawn_blocking(move || {
        tenant.tenant.lock().expect("tenant poisoned").query(q)
    })
    .await??;
    Ok(Json(resp))
}

#[derive(Deserialize)]
struct EventsParams {
    #[serde(default)]
    after: i64,
    #[serde(default = "default_limit")]
    limit: u32,
}

fn default_limit() -> u32 {
    500
}

async fn events(
    Authed { tenant }: Authed,
    UrlQuery(p): UrlQuery<EventsParams>,
) -> Result<Json<Vec<EventRecord>>, HttpError> {
    let limit = p.limit.clamp(1, 5_000);
    let records = tokio::task::spawn_blocking(move || {
        tenant
            .tenant
            .lock()
            .expect("tenant poisoned")
            .events_after(p.after, limit)
    })
    .await??;
    Ok(Json(records))
}

/// Server-sent events carrying `StreamMessage` invalidations. If a client lags
/// and messages are dropped, it receives a `resync` event and should re-query.
async fn stream(
    Authed { tenant }: Authed,
) -> Sse<impl Stream<Item = Result<SseEvent, Infallible>>> {
    let rx = tenant.events.subscribe();
    let stream = BroadcastStream::new(rx).map(move |item| {
        // Holding `tenant` keeps the handle from being evicted while streaming.
        let _keepalive = &tenant;
        Ok(match item {
            Ok(msg) => SseEvent::default()
                .event("invalidate")
                .json_data(&msg)
                .unwrap_or_else(|_| SseEvent::default().event("resync")),
            Err(_lagged) => SseEvent::default().event("resync").data("{}"),
        })
    });
    Sse::new(stream).keep_alive(KeepAlive::new().interval(Duration::from_secs(15)))
}
