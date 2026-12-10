use ferrum_core::config::Config;
use ferrum_core::db;
use ferrum_core::ws::WsEvent;
use ferrum_server::build_router;
use ferrum_server::state::{default_http_client, AppState};
use ferrum_server::ws::WsHub;
use std::sync::Arc;
use tokio::sync::broadcast;
use tracing_subscriber::{layer::SubscriberExt, util::SubscriberInitExt};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    dotenvy::dotenv().ok();

    tracing_subscriber::registry()
        .with(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "ferrum=info,tower_http=info".into()),
        )
        .with(tracing_subscriber::fmt::layer())
        .init();

    let config = Config::from_env()?;
    tracing::info!("Starting Ferrum on {}:{}", config.host, config.port);

    tokio::fs::create_dir_all(&config.upload_dir).await?;

    let db = db::init_pool(&config.database_url).await?;
    let (tx, _) = broadcast::channel::<WsEvent>(512);

    let state = AppState {
        db,
        config: config.clone(),
        tx,
        http_client: default_http_client(),
        ws_hub: Arc::new(WsHub::new()),
    };

    let app = build_router(state);

    let addr = format!("{}:{}", config.host, config.port);
    let listener = tokio::net::TcpListener::bind(&addr).await?;
    tracing::info!("Ferrum listening on http://{}", addr);

    axum::serve(listener, app).await?;
    Ok(())
}
