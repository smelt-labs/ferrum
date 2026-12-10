pub mod agents;
pub mod auth;

use crate::state::AppState;
use axum::{routing::get, Json, Router};
use serde_json::{json, Value};

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/info", get(info))
        .merge(auth::router())
        .merge(agents::router())
}

async fn info() -> Json<Value> {
    Json(json!({
        "ok": true,
        "name": "ferrum",
        "version": env!("CARGO_PKG_VERSION"),
        "runtime": "rust-axum-postgres"
    }))
}
