use crate::ws::WsHub;
use ferrum_core::config::Config;
use ferrum_core::ws::WsEvent;
use sqlx::PgPool;
use std::sync::Arc;
use tokio::sync::broadcast;

#[derive(Clone)]
pub struct AppState {
    pub db: PgPool,
    pub config: Config,
    pub tx: broadcast::Sender<WsEvent>,
    pub http_client: reqwest::Client,
    pub ws_hub: Arc<WsHub>,
}

pub fn default_http_client() -> reqwest::Client {
    reqwest::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(5))
        .timeout(std::time::Duration::from_secs(10))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new())
}
