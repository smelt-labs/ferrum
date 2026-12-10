use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct ReportingEvent {
    pub id: i64,
    pub name: String,
    pub value: f64,
    pub value_in_business_hours: Option<f64>,
    pub account_id: i32,
    pub inbox_id: Option<i32>,
    pub user_id: Option<i32>,
    pub conversation_id: Option<i32>,
    pub event_start_time: Option<DateTime<Utc>>,
    pub event_end_time: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReportSummary {
    pub conversations_count: i64,
    pub incoming_messages_count: i64,
    pub outgoing_messages_count: i64,
    pub avg_first_response_time: f64,
    pub avg_resolution_time: f64,
    pub resolutions_count: i64,
    pub reply_time: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub previous: Option<Box<ReportSummary>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TimeseriesPoint {
    pub value: f64,
    pub timestamp: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DimensionReportItem {
    pub id: i32,
    pub name: String,
    pub conversations_count: i64,
    pub avg_first_response_time: f64,
    pub avg_resolution_time: f64,
    pub resolutions_count: i64,
}
