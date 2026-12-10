pub mod api;
pub mod frontend;
pub mod services;
pub mod state;
pub mod ws;

use crate::state::AppState;
use axum::{routing::any, Router};
use ferrum_core::error::AppError;
use tower_http::cors::{Any, CorsLayer};
use tower_http::trace::TraceLayer;

async fn api_not_found() -> AppError {
    AppError::NotFound("Not found".to_string())
}

pub fn build_router(state: AppState) -> Router {
    let cors = CorsLayer::new()
        .allow_origin(Any)
        .allow_methods(Any)
        .allow_headers(Any)
        .expose_headers(Any);

    Router::new()
        .merge(ws::router())
        .merge(api::router())
        .route("/api", any(api_not_found))
        .route("/api/{*path}", any(api_not_found))
        .route("/public/api", any(api_not_found))
        .route("/public/api/{*path}", any(api_not_found))
        .fallback(frontend::static_handler)
        .layer(cors)
        .layer(TraceLayer::new_for_http())
        .with_state(state)
}
