use ferrum_core::config::Config;
use ferrum_core::ws::WsEvent;
use sqlx::PgPool;
use tokio::sync::broadcast;

#[derive(Clone)]
pub struct AppState {
    pub db: PgPool,
    pub config: Config,
    pub tx: broadcast::Sender<WsEvent>,
}
