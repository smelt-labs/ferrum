use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const ALLOWED_WEBHOOK_EVENTS: &[&str] = &[
    "conversation_created",
    "conversation_updated",
    "conversation_status_changed",
    "conversation_resolved",
    "message_created",
    "message_updated",
    "webwidget_triggered",
    "contact_created",
    "contact_updated",
    "conversation_typing_on",
    "conversation_typing_off",
    "conversation_mentioned",
    "inbox_created",
    "inbox_updated",
    "live_chat_conversation_updated",
];

#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct Webhook {
    pub id: i32,
    pub account_id: i32,
    pub inbox_id: Option<i32>,
    pub url: String,
    pub webhook_type: i32,
    pub subscriptions: Value,
    pub name: Option<String>,
    #[serde(skip_serializing)]
    pub secret: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WebhookView {
    pub id: i32,
    pub account_id: i32,
    pub inbox_id: Option<i32>,
    pub url: String,
    pub webhook_type: String,
    pub subscriptions: Vec<String>,
    pub name: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl From<Webhook> for WebhookView {
    fn from(w: Webhook) -> Self {
        let subscriptions = w
            .subscriptions
            .as_array()
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default();
        let webhook_type = match w.webhook_type {
            1 => "inbox_type".to_string(),
            _ => "account_type".to_string(),
        };
        Self {
            id: w.id,
            account_id: w.account_id,
            inbox_id: w.inbox_id,
            url: w.url,
            webhook_type,
            subscriptions,
            name: w.name,
            created_at: w.created_at,
            updated_at: w.updated_at,
        }
    }
}
