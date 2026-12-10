use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AttributeModel {
    ConversationAttribute = 0,
    ContactAttribute = 1,
    CompanyAttribute = 2,
}

impl AttributeModel {
    pub fn from_i32(v: i32) -> Self {
        match v {
            1 => Self::ContactAttribute,
            2 => Self::CompanyAttribute,
            _ => Self::ConversationAttribute,
        }
    }

    pub fn from_value(val: &Value) -> Option<Self> {
        if let Some(s) = val.as_str() {
            match s.trim().to_ascii_lowercase().as_str() {
                "conversation_attribute" | "conversation" | "0" => {
                    Some(Self::ConversationAttribute)
                }
                "contact_attribute" | "contact" | "1" => Some(Self::ContactAttribute),
                "company_attribute" | "company" | "2" => Some(Self::CompanyAttribute),
                _ => None,
            }
        } else if let Some(n) = val.as_i64() {
            match n {
                0 => Some(Self::ConversationAttribute),
                1 => Some(Self::ContactAttribute),
                2 => Some(Self::CompanyAttribute),
                _ => None,
            }
        } else {
            None
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::ConversationAttribute => "conversation_attribute",
            Self::ContactAttribute => "contact_attribute",
            Self::CompanyAttribute => "company_attribute",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AttributeDisplayType {
    Text = 0,
    Number = 1,
    Currency = 2,
    Percent = 3,
    Link = 4,
    Date = 5,
    List = 6,
    Checkbox = 7,
}

impl AttributeDisplayType {
    pub fn from_i32(v: i32) -> Self {
        match v {
            1 => Self::Number,
            2 => Self::Currency,
            3 => Self::Percent,
            4 => Self::Link,
            5 => Self::Date,
            6 => Self::List,
            7 => Self::Checkbox,
            _ => Self::Text,
        }
    }

    pub fn from_value(val: &Value) -> Option<Self> {
        if let Some(s) = val.as_str() {
            match s.trim().to_ascii_lowercase().as_str() {
                "text" | "0" => Some(Self::Text),
                "number" | "1" => Some(Self::Number),
                "currency" | "2" => Some(Self::Currency),
                "percent" | "3" => Some(Self::Percent),
                "link" | "4" => Some(Self::Link),
                "date" | "5" => Some(Self::Date),
                "list" | "6" => Some(Self::List),
                "checkbox" | "7" => Some(Self::Checkbox),
                _ => None,
            }
        } else if let Some(n) = val.as_i64() {
            match n {
                0 => Some(Self::Text),
                1 => Some(Self::Number),
                2 => Some(Self::Currency),
                3 => Some(Self::Percent),
                4 => Some(Self::Link),
                5 => Some(Self::Date),
                6 => Some(Self::List),
                7 => Some(Self::Checkbox),
                _ => None,
            }
        } else {
            None
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Number => "number",
            Self::Currency => "currency",
            Self::Percent => "percent",
            Self::Link => "link",
            Self::Date => "date",
            Self::List => "list",
            Self::Checkbox => "checkbox",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct CustomAttributeDefinition {
    pub id: i32,
    pub account_id: i32,
    pub attribute_display_name: String,
    pub attribute_key: String,
    pub attribute_display_type: i32,
    pub attribute_model: i32,
    pub default_value: Option<String>,
    pub attribute_values: Value,
    pub attribute_description: Option<String>,
    pub regex_pattern: Option<String>,
    pub regex_cue: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CustomAttributeDefinitionView {
    pub id: i32,
    pub account_id: i32,
    pub attribute_display_name: String,
    pub attribute_key: String,
    pub attribute_display_type: String,
    pub attribute_model: String,
    pub default_value: Option<String>,
    pub attribute_values: Value,
    pub attribute_description: Option<String>,
    pub regex_pattern: Option<String>,
    pub regex_cue: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl From<CustomAttributeDefinition> for CustomAttributeDefinitionView {
    fn from(d: CustomAttributeDefinition) -> Self {
        Self {
            id: d.id,
            account_id: d.account_id,
            attribute_display_name: d.attribute_display_name,
            attribute_key: d.attribute_key,
            attribute_display_type: AttributeDisplayType::from_i32(d.attribute_display_type)
                .as_str()
                .to_string(),
            attribute_model: AttributeModel::from_i32(d.attribute_model)
                .as_str()
                .to_string(),
            default_value: d.default_value,
            attribute_values: d.attribute_values,
            attribute_description: d.attribute_description,
            regex_pattern: d.regex_pattern,
            regex_cue: d.regex_cue,
            created_at: d.created_at,
            updated_at: d.updated_at,
        }
    }
}
