use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MacroVisibility {
    Personal = 0,
    Global = 1,
}

impl MacroVisibility {
    pub fn from_i32(v: i32) -> Self {
        match v {
            1 => Self::Global,
            _ => Self::Personal,
        }
    }

    pub fn from_str_opt(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "personal" | "0" => Some(Self::Personal),
            "global" | "1" => Some(Self::Global),
            _ => None,
        }
    }

    pub fn from_value(val: &Value) -> Option<Self> {
        if let Some(s) = val.as_str() {
            Self::from_str_opt(s)
        } else if let Some(n) = val.as_i64() {
            match n {
                0 => Some(Self::Personal),
                1 => Some(Self::Global),
                _ => None,
            }
        } else {
            None
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Personal => "personal",
            Self::Global => "global",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct Macro {
    pub id: i32,
    pub account_id: i32,
    pub name: String,
    pub visibility: i32,
    pub created_by_id: Option<i32>,
    pub updated_by_id: Option<i32>,
    pub actions: Value,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MacroView {
    pub id: i32,
    pub account_id: i32,
    pub name: String,
    pub visibility: String,
    pub created_by_id: Option<i32>,
    pub updated_by_id: Option<i32>,
    pub actions: Value,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl From<Macro> for MacroView {
    fn from(m: Macro) -> Self {
        Self {
            id: m.id,
            account_id: m.account_id,
            name: m.name,
            visibility: MacroVisibility::from_i32(m.visibility).as_str().to_string(),
            created_by_id: m.created_by_id,
            updated_by_id: m.updated_by_id,
            actions: m.actions,
            created_at: m.created_at,
            updated_at: m.updated_at,
        }
    }
}
