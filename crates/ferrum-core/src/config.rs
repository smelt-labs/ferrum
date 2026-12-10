use rand::RngCore;
use std::env;

#[derive(Debug, Clone)]
pub struct Config {
    pub host: String,
    pub port: u16,
    pub database_url: String,
    pub jwt_secret: String,
    pub upload_dir: String,
}

impl Config {
    pub fn from_env() -> anyhow::Result<Self> {
        let host = env::var("FERRUM_HOST").unwrap_or_else(|_| "0.0.0.0".to_string());
        let port = env::var("FERRUM_PORT")
            .ok()
            .and_then(|p| p.parse::<u16>().ok())
            .unwrap_or(3004);
        let database_url = env::var("DATABASE_URL")
            .unwrap_or_else(|_| "postgres://ferrum:ferrum@localhost:5432/ferrum".to_string());

        let jwt_secret = match env::var("FERRUM_JWT_SECRET") {
            Ok(s) if !s.trim().is_empty() => s,
            _ => {
                let mut bytes = [0u8; 32];
                rand::thread_rng().fill_bytes(&mut bytes);
                bytes.iter().map(|b| format!("{:02x}", b)).collect()
            }
        };

        let upload_dir =
            env::var("FERRUM_UPLOAD_DIR").unwrap_or_else(|_| "./uploads".to_string());

        Ok(Self {
            host,
            port,
            database_url,
            jwt_secret,
            upload_dir,
        })
    }
}
