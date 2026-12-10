use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ArticleStatus {
    Draft = 0,
    Published = 1,
    Archived = 2,
}

impl ArticleStatus {
    pub fn from_i32(v: i32) -> Self {
        match v {
            1 => Self::Published,
            2 => Self::Archived,
            _ => Self::Draft,
        }
    }

    pub fn from_str_opt(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "draft" | "0" => Some(Self::Draft),
            "published" | "1" => Some(Self::Published),
            "archived" | "2" => Some(Self::Archived),
            _ => None,
        }
    }

    pub fn from_value(val: &Value) -> Option<Self> {
        if let Some(s) = val.as_str() {
            Self::from_str_opt(s)
        } else if let Some(n) = val.as_i64() {
            match n {
                0 => Some(Self::Draft),
                1 => Some(Self::Published),
                2 => Some(Self::Archived),
                _ => None,
            }
        } else {
            None
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Draft => "draft",
            Self::Published => "published",
            Self::Archived => "archived",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct Portal {
    pub id: i32,
    pub account_id: i32,
    pub name: String,
    pub slug: String,
    pub custom_domain: Option<String>,
    pub color: Option<String>,
    pub homepage_link: Option<String>,
    pub page_title: Option<String>,
    pub header_text: Option<String>,
    pub archived: bool,
    pub config: Value,
    pub ssl_settings: Value,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct Category {
    pub id: i32,
    pub account_id: i32,
    pub portal_id: i32,
    pub name: String,
    pub slug: String,
    pub description: Option<String>,
    pub locale: String,
    pub position: i32,
    pub icon: Option<String>,
    pub parent_category_id: Option<i32>,
    pub associated_category_id: Option<i32>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct Folder {
    pub id: i32,
    pub account_id: i32,
    pub category_id: i32,
    pub name: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct Article {
    pub id: i32,
    pub account_id: i32,
    pub portal_id: i32,
    pub category_id: Option<i32>,
    pub folder_id: Option<i32>,
    pub author_id: Option<i32>,
    pub associated_article_id: Option<i32>,
    pub title: String,
    pub slug: String,
    pub content: String,
    pub description: Option<String>,
    pub status: i32,
    pub views: i32,
    pub locale: String,
    pub position: i32,
    pub meta: Value,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArticleView {
    pub id: i32,
    pub account_id: i32,
    pub portal_id: i32,
    pub category_id: Option<i32>,
    pub folder_id: Option<i32>,
    pub author_id: Option<i32>,
    pub associated_article_id: Option<i32>,
    pub title: String,
    pub slug: String,
    pub content: String,
    pub description: Option<String>,
    pub status: String,
    pub views: i32,
    pub locale: String,
    pub position: i32,
    pub meta: Value,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl From<Article> for ArticleView {
    fn from(a: Article) -> Self {
        Self {
            id: a.id,
            account_id: a.account_id,
            portal_id: a.portal_id,
            category_id: a.category_id,
            folder_id: a.folder_id,
            author_id: a.author_id,
            associated_article_id: a.associated_article_id,
            title: a.title,
            slug: a.slug,
            content: a.content,
            description: a.description,
            status: ArticleStatus::from_i32(a.status).as_str().to_string(),
            views: a.views,
            locale: a.locale,
            position: a.position,
            meta: a.meta,
            created_at: a.created_at,
            updated_at: a.updated_at,
        }
    }
}
