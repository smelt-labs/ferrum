use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const ALLOWED_AUTOMATION_EVENTS: &[&str] = &[
    "conversation_created",
    "conversation_updated",
    "message_created",
    "conversation_opened",
    "conversation_resolved",
];

pub const ALLOWED_CONDITION_ATTRIBUTES: &[&str] = &[
    "status",
    "inbox_id",
    "assignee_id",
    "team_id",
    "priority",
    "campaign_id",
    "labels",
    "content",
    "message_type",
    "email",
    "phone_number",
    "name",
    "country_code",
    "city",
    "browser_language",
    "referer",
    "conversation_language",
];

pub const ALLOWED_FILTER_OPERATORS: &[&str] = &[
    "equal_to",
    "not_equal_to",
    "contains",
    "does_not_contain",
    "is_present",
    "is_not_present",
    "starts_with",
];

pub const ALLOWED_ACTION_NAMES: &[&str] = &[
    "add_label",
    "remove_label",
    "assign_agent",
    "assign_team",
    "change_status",
    "resolve_conversation",
    "snooze_conversation",
    "mute_conversation",
    "change_priority",
    "send_message",
    "send_webhook_event",
    "add_private_note",
    "send_email_transcript",
];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AutomationCondition {
    pub attribute_key: String,
    pub filter_operator: String,
    #[serde(default)]
    pub values: Vec<Value>,
    #[serde(default)]
    pub query_operator: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AutomationAction {
    pub action_name: String,
    #[serde(default)]
    pub action_params: Vec<Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct AutomationRule {
    pub id: i32,
    pub account_id: i32,
    pub name: String,
    pub description: Option<String>,
    pub event_name: String,
    pub conditions: Value,
    pub actions: Value,
    pub active: bool,
    pub execution_delay: Option<i32>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AutomationRuleView {
    pub id: i32,
    pub account_id: i32,
    pub name: String,
    pub description: Option<String>,
    pub event_name: String,
    pub conditions: Value,
    pub actions: Value,
    pub active: bool,
    pub execution_delay: Option<i32>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl From<AutomationRule> for AutomationRuleView {
    fn from(r: AutomationRule) -> Self {
        Self {
            id: r.id,
            account_id: r.account_id,
            name: r.name,
            description: r.description,
            event_name: r.event_name,
            conditions: r.conditions,
            actions: r.actions,
            active: r.active,
            execution_delay: r.execution_delay,
            created_at: r.created_at,
            updated_at: r.updated_at,
        }
    }
}
