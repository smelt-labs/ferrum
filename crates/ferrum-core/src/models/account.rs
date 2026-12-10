use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct Account {
    pub id: i32,
    pub name: String,
    pub locale: i32,
    pub domain: Option<String>,
    pub support_email: Option<String>,
    pub feature_flags: i64,
    pub feature_flags_ext_1: i64,
    pub auto_resolve_duration: Option<i32>,
    pub limits: Value,
    pub custom_attributes: Value,
    pub internal_attributes: Value,
    pub settings: Value,
    pub status: i32,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AccountMembership {
    pub id: i32,
    pub name: String,
    pub status: String,
    pub role: String,
    pub permissions: Vec<String>,
    pub availability: String,
    pub availability_status: String,
    pub auto_offline: bool,
    pub active_at: Option<DateTime<Utc>>,
}
