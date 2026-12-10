use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[repr(i32)]
pub enum MessageType {
    Incoming = 0,
    Outgoing = 1,
    Activity = 2,
    Template = 3,
}

impl MessageType {
    pub fn from_i32(v: i32) -> Self {
        match v {
            1 => Self::Outgoing,
            2 => Self::Activity,
            3 => Self::Template,
            _ => Self::Incoming,
        }
    }

    pub fn from_str_or_int(s: &str) -> Option<Self> {
        match s.trim().to_lowercase().as_str() {
            "incoming" | "0" => Some(Self::Incoming),
            "outgoing" | "1" => Some(Self::Outgoing),
            "activity" | "2" => Some(Self::Activity),
            "template" | "3" => Some(Self::Template),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[repr(i32)]
pub enum ContentType {
    Text = 0,
    InputText = 1,
    InputTextarea = 2,
    InputEmail = 3,
    InputSelect = 4,
    Cards = 5,
    Form = 6,
    Article = 7,
    IncomingEmail = 8,
    InputCsat = 9,
    Integrations = 10,
    Sticker = 11,
    VoiceCall = 12,
}

impl ContentType {
    pub fn from_i32(v: i32) -> Self {
        match v {
            1 => Self::InputText,
            2 => Self::InputTextarea,
            3 => Self::InputEmail,
            4 => Self::InputSelect,
            5 => Self::Cards,
            6 => Self::Form,
            7 => Self::Article,
            8 => Self::IncomingEmail,
            9 => Self::InputCsat,
            10 => Self::Integrations,
            11 => Self::Sticker,
            12 => Self::VoiceCall,
            _ => Self::Text,
        }
    }

    pub fn from_str_opt(s: &str) -> Option<Self> {
        match s.trim().to_lowercase().as_str() {
            "text" | "0" => Some(Self::Text),
            "input_text" | "1" => Some(Self::InputText),
            "input_textarea" | "2" => Some(Self::InputTextarea),
            "input_email" | "3" => Some(Self::InputEmail),
            "input_select" | "4" => Some(Self::InputSelect),
            "cards" | "5" => Some(Self::Cards),
            "form" | "6" => Some(Self::Form),
            "article" | "7" => Some(Self::Article),
            "incoming_email" | "8" => Some(Self::IncomingEmail),
            "input_csat" | "9" => Some(Self::InputCsat),
            "integrations" | "10" => Some(Self::Integrations),
            "sticker" | "11" => Some(Self::Sticker),
            "voice_call" | "12" => Some(Self::VoiceCall),
            _ => None,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::InputText => "input_text",
            Self::InputTextarea => "input_textarea",
            Self::InputEmail => "input_email",
            Self::InputSelect => "input_select",
            Self::Cards => "cards",
            Self::Form => "form",
            Self::Article => "article",
            Self::IncomingEmail => "incoming_email",
            Self::InputCsat => "input_csat",
            Self::Integrations => "integrations",
            Self::Sticker => "sticker",
            Self::VoiceCall => "voice_call",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[repr(i32)]
pub enum MessageStatus {
    Sent = 0,
    Delivered = 1,
    Read = 2,
    Failed = 3,
}

impl MessageStatus {
    pub fn from_i32(v: i32) -> Self {
        match v {
            1 => Self::Delivered,
            2 => Self::Read,
            3 => Self::Failed,
            _ => Self::Sent,
        }
    }

    pub fn from_str_opt(s: &str) -> Option<Self> {
        match s.trim().to_lowercase().as_str() {
            "sent" | "0" => Some(Self::Sent),
            "delivered" | "1" => Some(Self::Delivered),
            "read" | "2" => Some(Self::Read),
            "failed" | "3" => Some(Self::Failed),
            _ => None,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Sent => "sent",
            Self::Delivered => "delivered",
            Self::Read => "read",
            Self::Failed => "failed",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[repr(i32)]
pub enum FileType {
    Image = 0,
    Audio = 1,
    Video = 2,
    File = 3,
    Location = 4,
    Fallback = 5,
    Share = 6,
    StoryMention = 7,
    Contact = 8,
    IgReel = 9,
    IgPost = 10,
    IgStory = 11,
    Embed = 12,
}

impl FileType {
    pub fn from_i32(v: i32) -> Self {
        match v {
            0 => Self::Image,
            1 => Self::Audio,
            2 => Self::Video,
            4 => Self::Location,
            5 => Self::Fallback,
            6 => Self::Share,
            7 => Self::StoryMention,
            8 => Self::Contact,
            9 => Self::IgReel,
            10 => Self::IgPost,
            11 => Self::IgStory,
            12 => Self::Embed,
            _ => Self::File,
        }
    }

    pub fn from_mime(mime: &str) -> Self {
        let lower = mime.to_lowercase();
        if lower.starts_with("image/") {
            Self::Image
        } else if lower.starts_with("audio/") {
            Self::Audio
        } else if lower.starts_with("video/") {
            Self::Video
        } else {
            Self::File
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Image => "image",
            Self::Audio => "audio",
            Self::Video => "video",
            Self::File => "file",
            Self::Location => "location",
            Self::Fallback => "fallback",
            Self::Share => "share",
            Self::StoryMention => "story_mention",
            Self::Contact => "contact",
            Self::IgReel => "ig_reel",
            Self::IgPost => "ig_post",
            Self::IgStory => "ig_story",
            Self::Embed => "embed",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct Message {
    pub id: i32,
    pub content: Option<String>,
    pub account_id: i32,
    pub inbox_id: i32,
    pub conversation_id: i32,
    pub message_type: i32,
    pub private: bool,
    pub status: i32,
    pub source_id: Option<String>,
    pub content_type: i32,
    pub content_attributes: Value,
    pub sender_type: Option<String>,
    pub sender_id: Option<i64>,
    pub external_source_ids: Value,
    pub additional_attributes: Value,
    pub processed_message_content: Option<String>,
    pub sentiment: Option<Value>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct Attachment {
    pub id: i32,
    pub file_type: i32,
    pub external_url: Option<String>,
    pub coordinates_lat: Option<f64>,
    pub coordinates_long: Option<f64>,
    pub message_id: i32,
    pub account_id: i32,
    pub fallback_title: Option<String>,
    pub extension: Option<String>,
    pub file_name: Option<String>,
    pub content_type: Option<String>,
    pub byte_size: Option<i64>,
    pub storage_key: Option<String>,
    pub meta: Value,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize)]
pub struct AttachmentView {
    pub id: i32,
    pub message_id: i32,
    pub file_type: String,
    pub account_id: i32,
    pub extension: Option<String>,
    pub data_url: String,
    pub thumb_url: String,
    pub file_size: Option<i64>,
    pub file_name: Option<String>,
}

impl AttachmentView {
    pub fn from_attachment(a: Attachment) -> Self {
        let storage_key = a.storage_key.clone().unwrap_or_default();
        let fname = a.file_name.clone().unwrap_or_else(|| "file".to_string());
        let data_url = if let Some(ext) = a.external_url.clone().filter(|s| !s.is_empty()) {
            ext
        } else {
            format!("/api/v1/attachments/{}/{}", storage_key, fname)
        };
        Self {
            id: a.id,
            message_id: a.message_id,
            file_type: FileType::from_i32(a.file_type).as_str().to_string(),
            account_id: a.account_id,
            extension: a.extension,
            data_url: data_url.clone(),
            thumb_url: data_url,
            file_size: a.byte_size,
            file_name: a.file_name,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct MessageView {
    pub id: i32,
    pub content: Option<String>,
    pub account_id: i32,
    pub inbox_id: i32,
    pub conversation_id: i32,
    pub message_type: i32,
    pub content_type: String,
    pub status: String,
    pub private: bool,
    pub source_id: Option<String>,
    pub content_attributes: Value,
    pub echo_id: Option<String>,
    pub sender_type: Option<String>,
    pub sender_id: Option<i64>,
    pub sender: Option<Value>,
    pub attachments: Vec<AttachmentView>,
    pub created_at: i64,
}

impl MessageView {
    pub fn from_message(
        m: Message,
        attachments: Vec<AttachmentView>,
        sender: Option<Value>,
        conversation_display_id: Option<i32>,
    ) -> Self {
        let echo_id = m
            .content_attributes
            .get("echo_id")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        Self {
            id: m.id,
            content: m.content,
            account_id: m.account_id,
            inbox_id: m.inbox_id,
            conversation_id: conversation_display_id.unwrap_or(m.conversation_id),
            message_type: m.message_type,
            content_type: ContentType::from_i32(m.content_type).as_str().to_string(),
            status: MessageStatus::from_i32(m.status).as_str().to_string(),
            private: m.private,
            source_id: m.source_id,
            content_attributes: m.content_attributes,
            echo_id,
            sender_type: m.sender_type,
            sender_id: m.sender_id,
            sender,
            attachments,
            created_at: m.created_at.timestamp(),
        }
    }
}
