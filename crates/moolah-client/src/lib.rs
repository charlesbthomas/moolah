//! Typed client for the Moolah API. The TUI uses it today; any future Rust
//! client (or an FFI layer for mobile) can reuse it unchanged.

use futures_util::StreamExt;
use moolah_api::{
    ApiError, Command, CommandEnvelope, CommandResponse, EventRecord, Query, QueryResponse,
    QueryResult, StreamMessage,
};
use serde::{Serialize, de::DeserializeOwned};
use tokio::sync::mpsc;

#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    #[error("http error: {0}")]
    Http(#[from] reqwest::Error),
    #[error("server returned {status}: {error}")]
    Api {
        status: reqwest::StatusCode,
        error: ApiError,
    },
    #[error("unexpected response: {0}")]
    Unexpected(String),
}

pub type Result<T> = std::result::Result<T, ClientError>;

/// A message from the live event stream.
#[derive(Debug, Clone, PartialEq)]
pub enum Live {
    Invalidate(StreamMessage),
    /// Messages were dropped; re-query everything on screen.
    Resync,
}

#[derive(Clone)]
pub struct MoolahClient {
    http: reqwest::Client,
    base: String,
    token: String,
    source: String,
}

impl MoolahClient {
    pub fn new(base_url: impl Into<String>, token: impl Into<String>) -> Self {
        Self {
            http: reqwest::Client::new(),
            base: base_url.into().trim_end_matches('/').to_string(),
            token: token.into(),
            source: "client".into(),
        }
    }

    /// Tag every command with an origin for the audit trail ("tui", "ios", ...).
    pub fn with_source(mut self, source: impl Into<String>) -> Self {
        self.source = source.into();
        self
    }

    pub async fn health(&self) -> Result<()> {
        self.http
            .get(format!("{}/v1/health", self.base))
            .send()
            .await?
            .error_for_status()?;
        Ok(())
    }

    /// Sends a command with a fresh idempotency key.
    pub async fn execute(&self, command: Command) -> Result<CommandResponse> {
        self.execute_envelope(CommandEnvelope::new(command).with_source(self.source.clone()))
            .await
    }

    /// Sends a command under a caller-chosen idempotency key, so a UI can retry
    /// a submit that failed in transit without risking a double write.
    pub async fn execute_with_key(
        &self,
        idempotency_key: uuid::Uuid,
        command: Command,
    ) -> Result<CommandResponse> {
        self.execute_envelope(CommandEnvelope {
            idempotency_key,
            source: Some(self.source.clone()),
            command,
        })
        .await
    }

    /// Sends a prepared envelope. Re-sending the same envelope (e.g. from an
    /// offline queue) is safe.
    pub async fn execute_envelope(&self, envelope: CommandEnvelope) -> Result<CommandResponse> {
        self.post("/v1/commands", &envelope).await
    }

    pub async fn query(&self, query: Query) -> Result<QueryResponse> {
        self.post("/v1/queries", &query).await
    }

    pub async fn events_after(&self, after: i64, limit: u32) -> Result<Vec<EventRecord>> {
        let resp = self
            .http
            .get(format!("{}/v1/events", self.base))
            .bearer_auth(&self.token)
            .query(&[("after", after.to_string()), ("limit", limit.to_string())])
            .send()
            .await?;
        decode(resp).await
    }

    /// Subscribes to `/v1/events/stream`. The channel closes when the
    /// connection drops; callers should reconnect and re-query.
    pub async fn subscribe(&self) -> Result<mpsc::Receiver<Live>> {
        let resp = self
            .http
            .get(format!("{}/v1/events/stream", self.base))
            .bearer_auth(&self.token)
            .send()
            .await?;
        if !resp.status().is_success() {
            return Err(api_error(resp).await);
        }

        let (tx, rx) = mpsc::channel(64);
        let mut body = resp.bytes_stream();
        tokio::spawn(async move {
            let mut buf = String::new();
            while let Some(Ok(chunk)) = body.next().await {
                buf.push_str(&String::from_utf8_lossy(&chunk));
                while let Some(end) = buf.find("\n\n") {
                    let frame: String = buf.drain(..end + 2).collect();
                    if let Some(live) = parse_sse_frame(&frame)
                        && tx.send(live).await.is_err()
                    {
                        return;
                    }
                }
            }
        });
        Ok(rx)
    }

    async fn post<B: Serialize, T: DeserializeOwned>(&self, path: &str, body: &B) -> Result<T> {
        let resp = self
            .http
            .post(format!("{}{}", self.base, path))
            .bearer_auth(&self.token)
            .json(body)
            .send()
            .await?;
        decode(resp).await
    }
}

/// Convenience accessors that unwrap the expected `QueryResult` variant.
impl MoolahClient {
    pub async fn accounts(&self) -> Result<(i64, Vec<moolah_api::AccountSummary>)> {
        match self.query(Query::Accounts).await? {
            QueryResponse {
                seq,
                result: QueryResult::Accounts(v),
            } => Ok((seq, v)),
            other => Err(ClientError::Unexpected(format!("{other:?}"))),
        }
    }

    pub async fn categories(&self) -> Result<(i64, Vec<moolah_api::Category>)> {
        match self.query(Query::Categories).await? {
            QueryResponse {
                seq,
                result: QueryResult::Categories(v),
            } => Ok((seq, v)),
            other => Err(ClientError::Unexpected(format!("{other:?}"))),
        }
    }

    pub async fn register(
        &self,
        account_id: uuid::Uuid,
    ) -> Result<(i64, Vec<moolah_api::TransactionRow>)> {
        match self.query(Query::AccountRegister { account_id }).await? {
            QueryResponse {
                seq,
                result: QueryResult::AccountRegister(v),
            } => Ok((seq, v)),
            other => Err(ClientError::Unexpected(format!("{other:?}"))),
        }
    }

    pub async fn budget_month(&self, month: &str) -> Result<(i64, moolah_api::BudgetMonthView)> {
        match self
            .query(Query::BudgetMonth {
                month: month.to_string(),
            })
            .await?
        {
            QueryResponse {
                seq,
                result: QueryResult::BudgetMonth(v),
            } => Ok((seq, v)),
            other => Err(ClientError::Unexpected(format!("{other:?}"))),
        }
    }
}

async fn decode<T: DeserializeOwned>(resp: reqwest::Response) -> Result<T> {
    if resp.status().is_success() {
        Ok(resp.json().await?)
    } else {
        Err(api_error(resp).await)
    }
}

async fn api_error(resp: reqwest::Response) -> ClientError {
    let status = resp.status();
    match resp.json::<ApiError>().await {
        Ok(error) => ClientError::Api { status, error },
        Err(e) => ClientError::Http(e),
    }
}

fn parse_sse_frame(frame: &str) -> Option<Live> {
    let mut event = "message";
    let mut data = String::new();
    for line in frame.lines() {
        if let Some(v) = line.strip_prefix("event:") {
            event = v.trim();
        } else if let Some(v) = line.strip_prefix("data:") {
            data.push_str(v.trim_start());
        }
    }
    match event {
        "invalidate" => serde_json::from_str(&data).ok().map(Live::Invalidate),
        "resync" => Some(Live::Resync),
        _ => None, // keep-alive comments and unknown events
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_sse_frames() {
        let frame = "event: invalidate\ndata: {\"seq\":3,\"event_type\":\"x\",\"affected\":[\"accounts\"]}\n\n";
        assert_eq!(
            parse_sse_frame(frame),
            Some(Live::Invalidate(StreamMessage {
                seq: 3,
                event_type: "x".into(),
                affected: vec!["accounts".into()],
            }))
        );
        assert_eq!(
            parse_sse_frame("event: resync\ndata: {}\n\n"),
            Some(Live::Resync)
        );
        assert_eq!(parse_sse_frame(":\n\n"), None);
    }
}
