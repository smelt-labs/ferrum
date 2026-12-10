pub mod agent_bots;
pub mod agents;
pub mod auth;
pub mod automation_rules;
pub mod canned_responses;
pub mod contacts;
pub mod conversations;
pub mod custom_attribute_definitions;
pub mod help_center;
pub mod inboxes;
pub mod labels;
pub mod macros;
pub mod messages;
pub mod public_inbox;
pub mod reports;
pub mod teams;
pub mod webhooks;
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
        .merge(webhooks::router())
        .merge(automation_rules::router())
        .merge(macros::router())
        .merge(custom_attribute_definitions::router())
        .merge(agent_bots::router())
        .merge(reports::router())
        .merge(help_center::router())
}

async fn info() -> Json<Value> {
    Json(json!({
        "ok": true,
        "name": "ferrum",
        "version": env!("CARGO_PKG_VERSION"),
        "runtime": "rust-axum-postgres"
    }))
}
