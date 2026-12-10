use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::str::FromStr;

#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct Inbox {
    pub id: i32,
    pub channel_id: i32,
    pub channel_type: String,
    pub account_id: i32,
    pub name: String,
    pub enable_auto_assignment: bool,
    pub greeting_enabled: bool,
    pub greeting_message: Option<String>,
    pub email_address: Option<String>,
    pub working_hours_enabled: bool,
    pub out_of_office_message: Option<String>,
    pub timezone: String,
    pub enable_email_collect: bool,
    pub csat_survey_enabled: bool,
    pub allow_messages_after_resolved: bool,
    pub auto_assignment_config: Value,
    pub lock_to_single_conversation: bool,
    pub portal_id: Option<i32>,
    pub sender_name_type: i32,
    pub business_name: Option<String>,
    pub csat_config: Value,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct ChannelWebWidget {
    pub id: i32,
    pub website_url: Option<String>,
    pub account_id: i32,
    pub website_token: String,
    pub widget_color: String,
    pub welcome_title: Option<String>,
    pub welcome_tagline: Option<String>,
    pub feature_flags: i32,
    pub reply_time: i32,
    pub hmac_token: String,
    pub pre_chat_form_enabled: bool,
    pub pre_chat_form_options: Value,
    pub hmac_mandatory: bool,
    pub continuity_via_email: bool,
    pub allowed_domains: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct ChannelApi {
    pub id: i32,
    pub account_id: i32,
    pub webhook_url: Option<String>,
    pub identifier: String,
    pub hmac_token: String,
    pub hmac_mandatory: bool,
    pub additional_attributes: Value,
    pub secret: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct WorkingHour {
    pub id: i64,
    pub inbox_id: Option<i32>,
    pub account_id: i32,
    pub day_of_week: i32,
    pub closed_all_day: bool,
    pub open_all_day: bool,
    pub open_hour: Option<i32>,
    pub open_minutes: Option<i32>,
    pub close_hour: Option<i32>,
    pub close_minutes: Option<i32>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize)]
pub struct InboxView {
    pub id: i32,
    pub account_id: i32,
    pub channel_id: i32,
    pub channel_type: String,
    pub name: String,
    pub enable_auto_assignment: bool,
    pub greeting_enabled: bool,
    pub greeting_message: Option<String>,
    pub working_hours_enabled: bool,
    pub out_of_office_message: Option<String>,
    pub timezone: String,
    pub enable_email_collect: bool,
    pub csat_survey_enabled: bool,
    pub allow_messages_after_resolved: bool,
    pub lock_to_single_conversation: bool,
    pub sender_name_type: String,
    pub business_name: Option<String>,
    pub portal_id: Option<i32>,
    pub website_url: Option<String>,
    pub website_token: Option<String>,
    pub widget_color: Option<String>,
    pub welcome_title: Option<String>,
    pub welcome_tagline: Option<String>,
    pub hmac_token: Option<String>,
    pub hmac_mandatory: Option<bool>,
    pub pre_chat_form_enabled: Option<bool>,
    pub pre_chat_form_options: Option<Value>,
    pub continuity_via_email: Option<bool>,
    pub allowed_domains: Option<String>,
    pub reply_time: Option<String>,
    pub webhook_url: Option<String>,
    pub inbox_identifier: Option<String>,
    pub working_hours: Vec<WorkingHour>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

pub fn reply_time_str(reply_time: i32) -> &'static str {
    match reply_time {
        1 => "in_a_few_hours",
        2 => "in_a_day",
        _ => "in_a_few_minutes",
    }
}

pub fn sender_name_type_str(t: i32) -> &'static str {
    match t {
        1 => "professional",
        _ => "friendly",
    }
}

pub fn validate_timezone(tz: &str) -> Result<(), String> {
    chrono_tz::Tz::from_str(tz)
        .map(|_| ())
        .map_err(|_| format!("Invalid timezone: {}", tz))
}
