//! `GET /calendar.ics`: the dated tasks as an iCalendar feed.

use std::time::{SystemTime, UNIX_EPOCH};

use axum::Router;
use axum::extract::{Query, State};
use axum::http::header;
use axum::response::IntoResponse;
use axum::routing::get;
use serde::Deserialize;
use trackdo_core::time_entry::Timestamp;

use super::{ApiError, AppState};
use crate::calendar::render;
use crate::snapshot::replay;

pub(super) fn routes() -> Router<AppState> {
    Router::new().route("/calendar.ics", get(get_calendar))
}

/// Calendar apps can set neither headers nor the protocol version, so a
/// calendar token comes in the URL instead.
#[derive(Deserialize)]
struct CalendarQuery {
    token: Option<String>,
}

async fn get_calendar(
    Query(query): Query<CalendarQuery>,
    State(state): State<AppState>,
) -> Result<impl IntoResponse, ApiError> {
    let user = query
        .token
        .and_then(|token| state.calendar_tokens.verify(&token))
        .ok_or_else(ApiError::unauthorized)?;
    let log = state.store.ops_after(user, None, u32::MAX).await?;
    let tasks = replay(state.log_id, &log).tasks;
    Ok((
        [(header::CONTENT_TYPE, "text/calendar; charset=utf-8")],
        render(&tasks, now()),
    ))
}

fn now() -> Timestamp {
    let since_epoch = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    Timestamp(u64::try_from(since_epoch.as_millis()).unwrap_or(u64::MAX))
}
