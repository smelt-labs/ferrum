use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct AgentBot {
    pub id: i32,
    pub name: String,
    pub description: Option<String>,
    pub outgoing_url: Option<String>,
    pub account_id: Option<i32>,
    pub bot_type: i32,
    pub bot_config: Value,
    #[serde(skip_serializing)]
    pub secret: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentBotView {
    pub id: i32,
    pub name: String,
    pub description: Option<String>,
    pub outgoing_url: Option<String>,
    pub account_id: Option<i32>,
    pub bot_type: String,
    pub bot_config: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub access_token: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl AgentBotView {
    pub fn from_bot(bot: AgentBot, access_token: Option<String>) -> Self {
        Self {
            id: bot.id,
            name: bot.name,
            description: bot.description,
            outgoing_url: bot.outgoing_url,
            account_id: bot.account_id,
            bot_type: match bot.bot_type {
                0 => "webhook".to_string(),
                _ => "webhook".to_string(),
            },
            bot_config: bot.bot_config,
            access_token,
            created_at: bot.created_at,
            updated_at: bot.updated_at,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct AgentBotInbox {
    pub id: i32,
    pub inbox_id: i32,
    pub agent_bot_id: i32,
    pub status: i32,
    pub account_id: i32,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}
