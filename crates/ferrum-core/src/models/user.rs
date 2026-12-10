use crate::models::account::AccountMembership;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum UserRole {
    Agent = 0,
    Administrator = 1,
}

impl UserRole {
    pub fn from_i32(val: i32) -> Self {
        match val {
            1 => UserRole::Administrator,
            _ => UserRole::Agent,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            UserRole::Agent => "agent",
            UserRole::Administrator => "administrator",
        }
    }

    pub fn from_str_opt(s: &str) -> Option<Self> {
        match s.to_lowercase().as_str() {
            "agent" => Some(UserRole::Agent),
            "administrator" | "admin" => Some(UserRole::Administrator),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Availability {
    Online = 0,
    Offline = 1,
    Busy = 2,
}

impl Availability {
    pub fn from_i32(val: i32) -> Self {
        match val {
            1 => Availability::Offline,
            2 => Availability::Busy,
            _ => Availability::Online,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Availability::Online => "online",
            Availability::Offline => "offline",
            Availability::Busy => "busy",
        }
    }

    pub fn from_str_opt(s: &str) -> Option<Self> {
        match s.to_lowercase().as_str() {
            "online" => Some(Availability::Online),
            "offline" => Some(Availability::Offline),
            "busy" => Some(Availability::Busy),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct User {
    pub id: i32,
    pub provider: String,
    pub uid: String,
    #[serde(skip_serializing)]
    pub encrypted_password: String,
    pub name: String,
    pub display_name: Option<String>,
    pub email: String,
    #[serde(skip_serializing)]
    pub tokens: Value,
    pub pubsub_token: String,
    pub availability: i32,
    pub ui_settings: Value,
    pub custom_attributes: Value,
    #[sqlx(rename = "type")]
    pub user_type: Option<String>,
    pub message_signature: Option<String>,
    pub confirmed_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct AccountUser {
    pub id: i64,
    pub account_id: i32,
    pub user_id: i32,
    pub role: i32,
    pub inviter_id: Option<i32>,
    pub active_at: Option<DateTime<Utc>>,
    pub availability: i32,
    pub auto_offline: bool,
    pub accepts_conversations: bool,
    pub accepts_calls: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UserProfile {
    pub id: i32,
    pub uid: String,
    pub name: String,
    pub display_name: Option<String>,
    pub email: String,
    pub pubsub_token: String,
    pub availability_status: String,
    pub available_name: String,
    pub role: Option<String>,
    pub account_id: Option<i32>,
    pub access_token: Option<String>,
    pub ui_settings: Value,
    pub custom_attributes: Value,
    pub message_signature: Option<String>,
    pub confirmed: bool,
    pub accounts: Vec<AccountMembership>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentView {
    pub id: i32,
    pub account_id: i32,
    pub availability_status: String,
    pub auto_offline: bool,
    pub confirmed: bool,
    pub email: String,
    pub available_name: String,
    pub name: String,
    pub role: String,
    pub thumbnail: String,
}
