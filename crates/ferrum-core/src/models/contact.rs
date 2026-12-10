use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[repr(i32)]
pub enum ContactType {
    Visitor = 0,
    Lead = 1,
    Customer = 2,
}

impl ContactType {
    pub fn from_i32(v: i32) -> Self {
        match v {
            1 => Self::Lead,
            2 => Self::Customer,
            _ => Self::Visitor,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Visitor => "visitor",
            Self::Lead => "lead",
            Self::Customer => "customer",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct Contact {
    pub id: i32,
    pub name: String,
    pub middle_name: Option<String>,
    pub last_name: Option<String>,
    pub email: Option<String>,
    pub phone_number: Option<String>,
    pub account_id: i32,
    pub additional_attributes: Value,
    pub custom_attributes: Value,
    pub verified_attributes: Value,
    pub identifier: Option<String>,
    pub last_activity_at: Option<DateTime<Utc>>,
    pub contact_type: i32,
    pub location: Option<String>,
    pub country_code: Option<String>,
    pub blocked: bool,
    pub company_id: Option<i32>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct ContactInbox {
    pub id: i64,
    pub contact_id: i32,
    pub inbox_id: i32,
    pub source_id: String,
    pub hmac_verified: bool,
    pub pubsub_token: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct Note {
    pub id: i32,
    pub content: String,
    pub account_id: i32,
    pub contact_id: i32,
    pub user_id: Option<i32>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ContactInboxView {
    pub source_id: String,
    pub pubsub_token: String,
    pub hmac_verified: bool,
    pub inbox_id: i32,
}

#[derive(Debug, Clone, Serialize)]
pub struct ContactView {
    pub id: i32,
    pub name: String,
    pub middle_name: Option<String>,
    pub last_name: Option<String>,
    pub email: Option<String>,
    pub phone_number: Option<String>,
    pub identifier: Option<String>,
    pub contact_type: String,
    pub location: Option<String>,
    pub country_code: Option<String>,
    pub blocked: bool,
    pub additional_attributes: Value,
    pub custom_attributes: Value,
    pub last_activity_at: Option<i64>,
    pub created_at: i64,
    pub contact_inboxes: Vec<ContactInboxView>,
}

impl ContactView {
    pub fn from_contact(c: Contact, contact_inboxes: Vec<ContactInboxView>) -> Self {
        Self {
            id: c.id,
            name: c.name,
            middle_name: c.middle_name,
            last_name: c.last_name,
            email: c.email,
            phone_number: c.phone_number,
            identifier: c.identifier,
            contact_type: ContactType::from_i32(c.contact_type).as_str().to_string(),
            location: c.location,
            country_code: c.country_code,
            blocked: c.blocked,
            additional_attributes: c.additional_attributes,
            custom_attributes: c.custom_attributes,
            last_activity_at: c.last_activity_at.map(|t| t.timestamp()),
            created_at: c.created_at.timestamp(),
            contact_inboxes,
        }
    }
}
