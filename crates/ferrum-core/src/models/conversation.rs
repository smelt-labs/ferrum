use crate::models::message::MessageView;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[repr(i32)]
pub enum ConversationStatus {
    Open = 0,
    Resolved = 1,
    Pending = 2,
    Snoozed = 3,
}

impl ConversationStatus {
    pub fn from_i32(v: i32) -> Self {
        match v {
            1 => Self::Resolved,
            2 => Self::Pending,
            3 => Self::Snoozed,
            _ => Self::Open,
        }
    }

    pub fn from_str_opt(s: &str) -> Option<Self> {
        match s.trim().to_lowercase().as_str() {
            "open" | "0" => Some(Self::Open),
            "resolved" | "1" => Some(Self::Resolved),
            "pending" | "2" => Some(Self::Pending),
            "snoozed" | "3" => Some(Self::Snoozed),
            _ => None,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Resolved => "resolved",
            Self::Pending => "pending",
            Self::Snoozed => "snoozed",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[repr(i32)]
pub enum ConversationPriority {
    Low = 0,
    Medium = 1,
    High = 2,
    Urgent = 3,
}

impl ConversationPriority {
    pub fn from_i32(v: i32) -> Option<Self> {
        match v {
            0 => Some(Self::Low),
            1 => Some(Self::Medium),
            2 => Some(Self::High),
            3 => Some(Self::Urgent),
            _ => None,
        }
    }

    pub fn from_str_opt(s: &str) -> Option<Self> {
        match s.trim().to_lowercase().as_str() {
            "low" | "0" => Some(Self::Low),
            "medium" | "1" => Some(Self::Medium),
            "high" | "2" => Some(Self::High),
            "urgent" | "3" => Some(Self::Urgent),
            _ => None,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::Urgent => "urgent",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct Conversation {
    pub id: i32,
    pub account_id: i32,
    pub inbox_id: i32,
    pub status: i32,
    pub assignee_id: Option<i32>,
    pub contact_id: Option<i32>,
    pub display_id: i32,
    pub contact_last_seen_at: Option<DateTime<Utc>>,
    pub agent_last_seen_at: Option<DateTime<Utc>>,
    pub assignee_last_seen_at: Option<DateTime<Utc>>,
    pub additional_attributes: Value,
    pub custom_attributes: Value,
    pub contact_inbox_id: Option<i64>,
    pub uuid: uuid::Uuid,
    pub identifier: Option<String>,
    pub last_activity_at: DateTime<Utc>,
    pub last_message_at: Option<DateTime<Utc>>,
    pub status_changed_at: Option<DateTime<Utc>>,
    pub team_id: Option<i32>,
    pub campaign_id: Option<i32>,
    pub snoozed_until: Option<DateTime<Utc>>,
    pub first_reply_created_at: Option<DateTime<Utc>>,
    pub priority: Option<i32>,
    pub sla_policy_id: Option<i32>,
    pub waiting_since: Option<DateTime<Utc>>,
    pub cached_label_list: Option<String>,
    pub muted: bool,
    pub assignee_agent_bot_id: Option<i32>,
    pub ai_assignee_type: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ConversationView {
    pub id: i32,
    pub display_id: i32,
    pub account_id: i32,
    pub inbox_id: i32,
    pub status: String,
    pub priority: Option<String>,
    pub assignee_id: Option<i32>,
    pub team_id: Option<i32>,
    pub contact_id: Option<i32>,
    pub contact_inbox_id: Option<i64>,
    pub muted: bool,
    pub snoozed_until: Option<i64>,
    pub labels: Vec<String>,
    pub additional_attributes: Value,
    pub custom_attributes: Value,
    pub meta: Value,
    pub messages: Vec<MessageView>,
    pub unread_count: i64,
    pub last_activity_at: i64,
    pub created_at: i64,
    pub updated_at: i64,
    pub agent_last_seen_at: Option<i64>,
    pub assignee_last_seen_at: Option<i64>,
    pub contact_last_seen_at: Option<i64>,
    pub first_reply_created_at: Option<i64>,
    pub waiting_since: Option<i64>,
    pub uuid: String,
}
