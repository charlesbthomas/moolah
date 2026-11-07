use std::sync::Arc;

use axum::{extract::FromRequestParts, http::request::Parts};
use moolah_api::ErrorCode;
use moolah_control::TenantStatus;

use crate::{AppState, error::HttpError, tenants::TenantHandle};

/// Extractor: authenticates the bearer token and resolves the caller's tenant.
pub struct Authed {
    pub tenant: Arc<TenantHandle>,
}

impl FromRequestParts<AppState> for Authed {
    type Rejection = HttpError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, HttpError> {
        let token = parts
            .headers
            .get(axum::http::header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.strip_prefix("Bearer "))
            .map(str::to_owned)
            .ok_or_else(HttpError::unauthorized)?;

        let state = state.clone();
        tokio::task::spawn_blocking(move || {
            let info = {
                let control = state.control.lock().expect("control plane poisoned");
                let principal = control
                    .authenticate(&token)?
                    .ok_or_else(HttpError::unauthorized)?;
                control.tenant(principal.customer_id)?
            };
            if info.status != TenantStatus::Active {
                return Err(HttpError::new(
                    ErrorCode::Unauthorized,
                    "account is not active",
                ));
            }
            let tenant = state.tenants.get(info.customer_id, &info.db_file)?;
            Ok(Authed { tenant })
        })
        .await?
    }
}
