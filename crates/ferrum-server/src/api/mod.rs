pub mod agents;
pub mod auth;
pub mod canned_responses;
pub mod contacts;
pub mod conversations;
pub mod inboxes;
pub mod labels;
pub mod messages;
pub mod public_inbox;
pub mod teams;
pub mod widget;

use crate::state::AppState;
use axum::{routing::get, Json, Router};
use serde_json::{json, Value};

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/info", get(info))
        .merge(auth::router())
        .merge(agents::router())
        .merge(inboxes::router())
        .merge(teams::router())
        .merge(labels::router())
        .merge(canned_responses::router())
        .merge(contacts::router())
        .merge(conversations::router())
        .merge(messages::router())
        .merge(public_inbox::router())
        .merge(widget::router())
}

async fn info() -> Json<Value> {
    Json(json!({
        "ok": true,
        "name": "ferrum",
        "version": env!("CARGO_PKG_VERSION"),
        "runtime": "rust-axum-postgres"
    }))
}
