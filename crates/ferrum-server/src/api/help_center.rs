use crate::api::auth::{ensure_account_admin, ensure_account_member, AuthUser};
use crate::state::AppState;
use axum::{
    extract::{Path, Query, State},
    http::{header, HeaderMap, StatusCode},
    response::{Html, IntoResponse, Response},
    routing::get,
    Json, Router,
};
use ferrum_core::{
    error::{AppError, AppResult},
    models::help_center::{Article, ArticleStatus, ArticleView, Category, Portal},
};
use serde::Deserialize;
use serde_json::{json, Value};

pub fn router() -> Router<AppState> {
    Router::new()
        .route(
            "/api/v1/accounts/{account_id}/portals",
            get(list_portals).post(create_portal),
        )
        .route(
            "/api/v1/accounts/{account_id}/portals/{portal_slug}",
            get(get_portal).patch(update_portal).delete(delete_portal),
        )
        .route(
            "/api/v1/accounts/{account_id}/portals/{portal_slug}/categories",
            get(list_categories).post(create_category),
        )
        .route(
            "/api/v1/accounts/{account_id}/portals/{portal_slug}/categories/{id}",
            get(get_category)
                .patch(update_category)
                .delete(delete_category),
        )
        .route(
            "/api/v1/accounts/{account_id}/portals/{portal_slug}/articles",
            get(list_articles).post(create_article),
        )
        .route(
            "/api/v1/accounts/{account_id}/portals/{portal_slug}/articles/{id}",
            get(get_article).patch(update_article).delete(delete_article),
        )
        // Public Help Center routes
        .route("/hc/{portal_slug}", get(public_portal_root))
        .route("/hc/{portal_slug}/{locale}", get(public_portal_locale))
        .route(
            "/hc/{portal_slug}/categories/{category_slug}",
            get(public_category_root),
        )
        .route(
            "/hc/{portal_slug}/{locale}/categories/{category_slug}",
            get(public_category_locale),
        )
        .route(
            "/hc/{portal_slug}/articles/{article_slug}",
            get(public_article_root),
        )
        .route(
            "/hc/{portal_slug}/{locale}/articles/{article_slug}",
            get(public_article_locale),
        )
}

fn slugify(input: &str) -> String {
    let mut out = String::new();
    let mut prev_dash = false;
    for c in input.trim().to_ascii_lowercase().chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c);
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    if out.is_empty() {
        format!("item-{}", uuid::Uuid::new_v4().simple())
    } else {
        out
    }
}

fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

fn wants_json(headers: &HeaderMap, format_param: Option<&str>) -> bool {
    if format_param
        .map(|f| f.eq_ignore_ascii_case("json"))
        .unwrap_or(false)
    {
        return true;
    }
    headers
        .get(header::ACCEPT)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.contains("application/json"))
        .unwrap_or(false)
}

#[derive(Debug, Deserialize)]
struct PublicQuery {
    format: Option<String>,
}

#[derive(Debug, Deserialize)]
struct PortalPayload {
    name: Option<String>,
    slug: Option<String>,
    custom_domain: Option<String>,
    color: Option<String>,
    homepage_link: Option<String>,
    page_title: Option<String>,
    header_text: Option<String>,
    archived: Option<bool>,
    config: Option<Value>,
    portal: Option<Box<PortalPayload>>,
}

async fn resolve_portal(
    db: &sqlx::PgPool,
    account_id: i32,
    portal_slug: &str,
) -> AppResult<Portal> {
    sqlx::query_as::<_, Portal>(
        "SELECT * FROM portals WHERE account_id = $1 AND slug = $2 LIMIT 1",
    )
    .bind(account_id)
    .bind(portal_slug)
    .fetch_optional(db)
    .await?
    .ok_or_else(|| AppError::NotFound("Portal not found".to_string()))
}

async fn list_portals(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(account_id): Path<i32>,
) -> AppResult<Json<Value>> {
    ensure_account_member(&state.db, auth.user.id, account_id).await?;
    let rows = sqlx::query_as::<_, Portal>(
        "SELECT * FROM portals WHERE account_id = $1 ORDER BY id ASC",
    )
    .bind(account_id)
    .fetch_all(&state.db)
    .await?;
    Ok(Json(json!({ "payload": rows })))
}

async fn create_portal(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(account_id): Path<i32>,
    Json(payload): Json<PortalPayload>,
) -> AppResult<(StatusCode, Json<Value>)> {
    ensure_account_admin(&state.db, auth.user.id, account_id).await?;
    let inner = payload.portal.as_deref();

    let name = inner
        .and_then(|p| p.name.clone())
        .or(payload.name)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AppError::UnprocessableEntity("name is required".to_string()))?;

    let slug = inner
        .and_then(|p| p.slug.clone())
        .or(payload.slug)
        .map(|s| slugify(&s))
        .unwrap_or_else(|| slugify(&name));

    let custom_domain = inner
        .and_then(|p| p.custom_domain.clone())
        .or(payload.custom_domain);
    let color = inner
        .and_then(|p| p.color.clone())
        .or(payload.color)
        .unwrap_or_else(|| "#1f93ff".to_string());
    let homepage_link = inner
        .and_then(|p| p.homepage_link.clone())
        .or(payload.homepage_link);
    let page_title = inner
        .and_then(|p| p.page_title.clone())
        .or(payload.page_title);
    let header_text = inner
        .and_then(|p| p.header_text.clone())
        .or(payload.header_text);
    let archived = inner
        .and_then(|p| p.archived)
        .or(payload.archived)
        .unwrap_or(false);
    let config = inner
        .and_then(|p| p.config.clone())
        .or(payload.config)
        .unwrap_or_else(|| json!({"allowed_locales":["en"],"default_locale":"en"}));

    let created = sqlx::query_as::<_, Portal>(
        r#"
        INSERT INTO portals (
            account_id, name, slug, custom_domain, color, homepage_link,
            page_title, header_text, archived, config
        )
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)
        RETURNING *
        "#,
    )
    .bind(account_id)
    .bind(&name)
    .bind(&slug)
    .bind(custom_domain)
    .bind(&color)
    .bind(homepage_link)
    .bind(page_title)
    .bind(header_text)
    .bind(archived)
    .bind(config)
    .fetch_one(&state.db)
    .await
    .map_err(|e| {
        if let sqlx::Error::Database(db_err) = &e {
            if db_err.code().as_deref() == Some("23505") {
                return AppError::UnprocessableEntity(
                    "Portal slug has already been taken".to_string(),
                );
            }
        }
        AppError::Database(e)
    })?;

    Ok((StatusCode::CREATED, Json(json!({ "payload": created }))))
}

async fn get_portal(
    State(state): State<AppState>,
    auth: AuthUser,
    Path((account_id, portal_slug)): Path<(i32, String)>,
) -> AppResult<Json<Value>> {
    ensure_account_member(&state.db, auth.user.id, account_id).await?;
    let portal = resolve_portal(&state.db, account_id, &portal_slug).await?;
    Ok(Json(json!({ "payload": portal })))
}

async fn update_portal(
    State(state): State<AppState>,
    auth: AuthUser,
    Path((account_id, portal_slug)): Path<(i32, String)>,
    Json(payload): Json<PortalPayload>,
) -> AppResult<Json<Value>> {
    ensure_account_admin(&state.db, auth.user.id, account_id).await?;
    let existing = resolve_portal(&state.db, account_id, &portal_slug).await?;
    let inner = payload.portal.as_deref();

    let name = inner
        .and_then(|p| p.name.clone())
        .or(payload.name)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or(existing.name);
    let slug = inner
        .and_then(|p| p.slug.clone())
        .or(payload.slug)
        .map(|s| slugify(&s))
        .unwrap_or(existing.slug);
    let custom_domain = inner
        .and_then(|p| p.custom_domain.clone())
        .or(payload.custom_domain)
        .or(existing.custom_domain);
    let color = inner
        .and_then(|p| p.color.clone())
        .or(payload.color)
        .or(existing.color);
    let homepage_link = inner
        .and_then(|p| p.homepage_link.clone())
        .or(payload.homepage_link)
        .or(existing.homepage_link);
    let page_title = inner
        .and_then(|p| p.page_title.clone())
        .or(payload.page_title)
        .or(existing.page_title);
    let header_text = inner
        .and_then(|p| p.header_text.clone())
        .or(payload.header_text)
        .or(existing.header_text);
    let archived = inner
        .and_then(|p| p.archived)
        .or(payload.archived)
        .unwrap_or(existing.archived);
    let config = inner
        .and_then(|p| p.config.clone())
        .or(payload.config)
        .unwrap_or(existing.config);

    let updated = sqlx::query_as::<_, Portal>(
        r#"
        UPDATE portals
        SET name = $1, slug = $2, custom_domain = $3, color = $4, homepage_link = $5,
            page_title = $6, header_text = $7, archived = $8, config = $9, updated_at = NOW()
        WHERE id = $10 AND account_id = $11
        RETURNING *
        "#,
    )
    .bind(&name)
    .bind(&slug)
    .bind(custom_domain)
    .bind(color)
    .bind(homepage_link)
    .bind(page_title)
    .bind(header_text)
    .bind(archived)
    .bind(config)
    .bind(existing.id)
    .bind(account_id)
    .fetch_one(&state.db)
    .await
    .map_err(|e| {
        if let sqlx::Error::Database(db_err) = &e {
            if db_err.code().as_deref() == Some("23505") {
                return AppError::UnprocessableEntity(
                    "Portal slug has already been taken".to_string(),
                );
            }
        }
        AppError::Database(e)
    })?;

    Ok(Json(json!({ "payload": updated })))
}

async fn delete_portal(
    State(state): State<AppState>,
    auth: AuthUser,
    Path((account_id, portal_slug)): Path<(i32, String)>,
) -> AppResult<Json<Value>> {
    ensure_account_admin(&state.db, auth.user.id, account_id).await?;
    let res = sqlx::query("DELETE FROM portals WHERE account_id = $1 AND slug = $2")
        .bind(account_id)
        .bind(&portal_slug)
        .execute(&state.db)
        .await?;
    if res.rows_affected() == 0 {
        return Err(AppError::NotFound("Portal not found".to_string()));
    }
    Ok(Json(json!({ "ok": true })))
}

// ============================================================================
// Categories
// ============================================================================

#[derive(Debug, Deserialize)]
struct CategoryQuery {
    locale: Option<String>,
}

#[derive(Debug, Deserialize)]
struct CategoryPayload {
    name: Option<String>,
    slug: Option<String>,
    description: Option<String>,
    locale: Option<String>,
    position: Option<i32>,
    icon: Option<String>,
    parent_category_id: Option<i32>,
    category: Option<Box<CategoryPayload>>,
}

async fn list_categories(
    State(state): State<AppState>,
    auth: AuthUser,
    Path((account_id, portal_slug)): Path<(i32, String)>,
    Query(query): Query<CategoryQuery>,
) -> AppResult<Json<Value>> {
    ensure_account_member(&state.db, auth.user.id, account_id).await?;
    let portal = resolve_portal(&state.db, account_id, &portal_slug).await?;
    let rows = if let Some(ref loc) = query.locale {
        sqlx::query_as::<_, Category>(
            "SELECT * FROM categories WHERE portal_id = $1 AND account_id = $2 AND locale = $3 ORDER BY position ASC, id ASC",
        )
        .bind(portal.id)
        .bind(account_id)
        .bind(loc)
        .fetch_all(&state.db)
        .await?
    } else {
        sqlx::query_as::<_, Category>(
            "SELECT * FROM categories WHERE portal_id = $1 AND account_id = $2 ORDER BY position ASC, id ASC",
        )
        .bind(portal.id)
        .bind(account_id)
        .fetch_all(&state.db)
        .await?
    };
    Ok(Json(json!({ "payload": rows })))
}

async fn create_category(
    State(state): State<AppState>,
    auth: AuthUser,
    Path((account_id, portal_slug)): Path<(i32, String)>,
    Json(payload): Json<CategoryPayload>,
) -> AppResult<(StatusCode, Json<Value>)> {
    ensure_account_admin(&state.db, auth.user.id, account_id).await?;
    let portal = resolve_portal(&state.db, account_id, &portal_slug).await?;
    let inner = payload.category.as_deref();

    let name = inner
        .and_then(|p| p.name.clone())
        .or(payload.name)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AppError::UnprocessableEntity("name is required".to_string()))?;
    let slug = inner
        .and_then(|p| p.slug.clone())
        .or(payload.slug)
        .map(|s| slugify(&s))
        .unwrap_or_else(|| slugify(&name));
    let description = inner
        .and_then(|p| p.description.clone())
        .or(payload.description);
    let locale = inner
        .and_then(|p| p.locale.clone())
        .or(payload.locale)
        .unwrap_or_else(|| "en".to_string());
    let position = inner.and_then(|p| p.position).or(payload.position).unwrap_or(0);
    let icon = inner.and_then(|p| p.icon.clone()).or(payload.icon);
    let parent_category_id = inner
        .and_then(|p| p.parent_category_id)
        .or(payload.parent_category_id);

    let created = sqlx::query_as::<_, Category>(
        r#"
        INSERT INTO categories (
            account_id, portal_id, name, slug, description, locale, position, icon, parent_category_id
        )
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
        RETURNING *
        "#,
    )
    .bind(account_id)
    .bind(portal.id)
    .bind(&name)
    .bind(&slug)
    .bind(description)
    .bind(&locale)
    .bind(position)
    .bind(icon)
    .bind(parent_category_id)
    .fetch_one(&state.db)
    .await
    .map_err(|e| {
        if let sqlx::Error::Database(db_err) = &e {
            if db_err.code().as_deref() == Some("23505") {
                return AppError::UnprocessableEntity(
                    "Category slug already exists for this portal and locale".to_string(),
                );
            }
        }
        AppError::Database(e)
    })?;

    Ok((StatusCode::CREATED, Json(json!({ "payload": created }))))
}

async fn get_category(
    State(state): State<AppState>,
    auth: AuthUser,
    Path((account_id, portal_slug, id)): Path<(i32, String, i32)>,
) -> AppResult<Json<Value>> {
    ensure_account_member(&state.db, auth.user.id, account_id).await?;
    let portal = resolve_portal(&state.db, account_id, &portal_slug).await?;
    let cat = sqlx::query_as::<_, Category>(
        "SELECT * FROM categories WHERE id = $1 AND portal_id = $2 AND account_id = $3",
    )
    .bind(id)
    .bind(portal.id)
    .bind(account_id)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| AppError::NotFound("Category not found".to_string()))?;
    Ok(Json(json!({ "payload": cat })))
}

async fn update_category(
    State(state): State<AppState>,
    auth: AuthUser,
    Path((account_id, portal_slug, id)): Path<(i32, String, i32)>,
    Json(payload): Json<CategoryPayload>,
) -> AppResult<Json<Value>> {
    ensure_account_admin(&state.db, auth.user.id, account_id).await?;
    let portal = resolve_portal(&state.db, account_id, &portal_slug).await?;
    let existing = sqlx::query_as::<_, Category>(
        "SELECT * FROM categories WHERE id = $1 AND portal_id = $2 AND account_id = $3",
    )
    .bind(id)
    .bind(portal.id)
    .bind(account_id)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| AppError::NotFound("Category not found".to_string()))?;

    let inner = payload.category.as_deref();
    let name = inner
        .and_then(|p| p.name.clone())
        .or(payload.name)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or(existing.name);
    let slug = inner
        .and_then(|p| p.slug.clone())
        .or(payload.slug)
        .map(|s| slugify(&s))
        .unwrap_or(existing.slug);
    let description = inner
        .and_then(|p| p.description.clone())
        .or(payload.description)
        .or(existing.description);
    let locale = inner
        .and_then(|p| p.locale.clone())
        .or(payload.locale)
        .unwrap_or(existing.locale);
    let position = inner
        .and_then(|p| p.position)
        .or(payload.position)
        .unwrap_or(existing.position);
    let icon = inner
        .and_then(|p| p.icon.clone())
        .or(payload.icon)
        .or(existing.icon);

    let updated = sqlx::query_as::<_, Category>(
        r#"
        UPDATE categories
        SET name = $1, slug = $2, description = $3, locale = $4, position = $5, icon = $6, updated_at = NOW()
        WHERE id = $7 AND portal_id = $8 AND account_id = $9
        RETURNING *
        "#,
    )
    .bind(&name)
    .bind(&slug)
    .bind(description)
    .bind(&locale)
    .bind(position)
    .bind(icon)
    .bind(id)
    .bind(portal.id)
    .bind(account_id)
    .fetch_one(&state.db)
    .await
    .map_err(|e| {
        if let sqlx::Error::Database(db_err) = &e {
            if db_err.code().as_deref() == Some("23505") {
                return AppError::UnprocessableEntity(
                    "Category slug already exists for this portal and locale".to_string(),
                );
            }
        }
        AppError::Database(e)
    })?;

    Ok(Json(json!({ "payload": updated })))
}

async fn delete_category(
    State(state): State<AppState>,
    auth: AuthUser,
    Path((account_id, portal_slug, id)): Path<(i32, String, i32)>,
) -> AppResult<Json<Value>> {
    ensure_account_admin(&state.db, auth.user.id, account_id).await?;
    let portal = resolve_portal(&state.db, account_id, &portal_slug).await?;
    let res = sqlx::query(
        "DELETE FROM categories WHERE id = $1 AND portal_id = $2 AND account_id = $3",
    )
    .bind(id)
    .bind(portal.id)
    .bind(account_id)
    .execute(&state.db)
    .await?;
    if res.rows_affected() == 0 {
        return Err(AppError::NotFound("Category not found".to_string()));
    }
    Ok(Json(json!({ "ok": true })))
}

// ============================================================================
// Articles
// ============================================================================

#[derive(Debug, Deserialize)]
struct ArticleQuery {
    locale: Option<String>,
    category_id: Option<i32>,
    status: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ArticlePayload {
    title: Option<String>,
    slug: Option<String>,
    content: Option<String>,
    description: Option<String>,
    status: Option<Value>,
    category_id: Option<i32>,
    folder_id: Option<i32>,
    locale: Option<String>,
    position: Option<i32>,
    meta: Option<Value>,
    article: Option<Box<ArticlePayload>>,
}

async fn list_articles(
    State(state): State<AppState>,
    auth: AuthUser,
    Path((account_id, portal_slug)): Path<(i32, String)>,
    Query(query): Query<ArticleQuery>,
) -> AppResult<Json<Value>> {
    ensure_account_member(&state.db, auth.user.id, account_id).await?;
    let portal = resolve_portal(&state.db, account_id, &portal_slug).await?;

    let status_filter = query.status.as_deref().and_then(ArticleStatus::from_str_opt).map(|s| s as i32);
    let rows = sqlx::query_as::<_, Article>(
        r#"
        SELECT * FROM articles
        WHERE portal_id = $1 AND account_id = $2
          AND ($3::text IS NULL OR locale = $3)
          AND ($4::int IS NULL OR category_id = $4)
          AND ($5::int IS NULL OR status = $5)
        ORDER BY position ASC, id ASC
        "#,
    )
    .bind(portal.id)
    .bind(account_id)
    .bind(query.locale)
    .bind(query.category_id)
    .bind(status_filter)
    .fetch_all(&state.db)
    .await?;

    let views: Vec<ArticleView> = rows.into_iter().map(ArticleView::from).collect();
    Ok(Json(json!({ "payload": views })))
}

async fn create_article(
    State(state): State<AppState>,
    auth: AuthUser,
    Path((account_id, portal_slug)): Path<(i32, String)>,
    Json(payload): Json<ArticlePayload>,
) -> AppResult<(StatusCode, Json<Value>)> {
    ensure_account_member(&state.db, auth.user.id, account_id).await?;
    let portal = resolve_portal(&state.db, account_id, &portal_slug).await?;
    let inner = payload.article.as_deref();

    let title = inner
        .and_then(|p| p.title.clone())
        .or(payload.title)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AppError::UnprocessableEntity("title is required".to_string()))?;

    let slug = inner
        .and_then(|p| p.slug.clone())
        .or(payload.slug)
        .map(|s| slugify(&s))
        .unwrap_or_else(|| slugify(&title));

    let content = inner
        .and_then(|p| p.content.clone())
        .or(payload.content)
        .unwrap_or_default();
    let description = inner
        .and_then(|p| p.description.clone())
        .or(payload.description);

    let status = match inner.and_then(|p| p.status.clone()).or(payload.status) {
        Some(v) => ArticleStatus::from_value(&v)
            .ok_or_else(|| AppError::UnprocessableEntity("Invalid article status".to_string()))?,
        None => ArticleStatus::Draft,
    };

    let category_id = inner.and_then(|p| p.category_id).or(payload.category_id);
    if let Some(cid) = category_id {
        let cat_exists: Option<i32> = sqlx::query_scalar(
            "SELECT id FROM categories WHERE id = $1 AND portal_id = $2 AND account_id = $3",
        )
        .bind(cid)
        .bind(portal.id)
        .bind(account_id)
        .fetch_optional(&state.db)
        .await?;
        if cat_exists.is_none() {
            return Err(AppError::UnprocessableEntity(
                "Category not found in this portal".to_string(),
            ));
        }
    }

    let folder_id = inner.and_then(|p| p.folder_id).or(payload.folder_id);
    let locale = inner
        .and_then(|p| p.locale.clone())
        .or(payload.locale)
        .unwrap_or_else(|| "en".to_string());
    let position = inner.and_then(|p| p.position).or(payload.position).unwrap_or(0);
    let meta = inner
        .and_then(|p| p.meta.clone())
        .or(payload.meta)
        .unwrap_or_else(|| json!({}));

    let created = sqlx::query_as::<_, Article>(
        r#"
        INSERT INTO articles (
            account_id, portal_id, category_id, folder_id, author_id,
            title, slug, content, description, status, locale, position, meta
        )
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13)
        RETURNING *
        "#,
    )
    .bind(account_id)
    .bind(portal.id)
    .bind(category_id)
    .bind(folder_id)
    .bind(auth.user.id)
    .bind(&title)
    .bind(&slug)
    .bind(&content)
    .bind(description)
    .bind(status as i32)
    .bind(&locale)
    .bind(position)
    .bind(meta)
    .fetch_one(&state.db)
    .await
    .map_err(|e| {
        if let sqlx::Error::Database(db_err) = &e {
            if db_err.code().as_deref() == Some("23505") {
                return AppError::UnprocessableEntity(
                    "Article slug already exists in this portal".to_string(),
                );
            }
        }
        AppError::Database(e)
    })?;

    Ok((
        StatusCode::CREATED,
        Json(json!({ "payload": ArticleView::from(created) })),
    ))
}

async fn get_article(
    State(state): State<AppState>,
    auth: AuthUser,
    Path((account_id, portal_slug, id)): Path<(i32, String, i32)>,
) -> AppResult<Json<Value>> {
    ensure_account_member(&state.db, auth.user.id, account_id).await?;
    let portal = resolve_portal(&state.db, account_id, &portal_slug).await?;
    let article = sqlx::query_as::<_, Article>(
        "SELECT * FROM articles WHERE id = $1 AND portal_id = $2 AND account_id = $3",
    )
    .bind(id)
    .bind(portal.id)
    .bind(account_id)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| AppError::NotFound("Article not found".to_string()))?;

    Ok(Json(json!({ "payload": ArticleView::from(article) })))
}

async fn update_article(
    State(state): State<AppState>,
    auth: AuthUser,
    Path((account_id, portal_slug, id)): Path<(i32, String, i32)>,
    Json(payload): Json<ArticlePayload>,
) -> AppResult<Json<Value>> {
    ensure_account_member(&state.db, auth.user.id, account_id).await?;
    let portal = resolve_portal(&state.db, account_id, &portal_slug).await?;
    let existing = sqlx::query_as::<_, Article>(
        "SELECT * FROM articles WHERE id = $1 AND portal_id = $2 AND account_id = $3",
    )
    .bind(id)
    .bind(portal.id)
    .bind(account_id)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| AppError::NotFound("Article not found".to_string()))?;

    let inner = payload.article.as_deref();
    let title = inner
        .and_then(|p| p.title.clone())
        .or(payload.title)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or(existing.title);
    let slug = inner
        .and_then(|p| p.slug.clone())
        .or(payload.slug)
        .map(|s| slugify(&s))
        .unwrap_or(existing.slug);
    let content = inner
        .and_then(|p| p.content.clone())
        .or(payload.content)
        .unwrap_or(existing.content);
    let description = inner
        .and_then(|p| p.description.clone())
        .or(payload.description)
        .or(existing.description);
    let status = match inner.and_then(|p| p.status.clone()).or(payload.status) {
        Some(v) => ArticleStatus::from_value(&v)
            .ok_or_else(|| AppError::UnprocessableEntity("Invalid article status".to_string()))?
            as i32,
        None => existing.status,
    };
    let category_id = inner
        .and_then(|p| p.category_id)
        .or(payload.category_id)
        .or(existing.category_id);
    if let Some(cid) = category_id {
        let cat_exists: Option<i32> = sqlx::query_scalar(
            "SELECT id FROM categories WHERE id = $1 AND portal_id = $2 AND account_id = $3",
        )
        .bind(cid)
        .bind(portal.id)
        .bind(account_id)
        .fetch_optional(&state.db)
        .await?;
        if cat_exists.is_none() {
            return Err(AppError::UnprocessableEntity(
                "Category not found in this portal".to_string(),
            ));
        }
    }
    let locale = inner
        .and_then(|p| p.locale.clone())
        .or(payload.locale)
        .unwrap_or(existing.locale);
    let position = inner
        .and_then(|p| p.position)
        .or(payload.position)
        .unwrap_or(existing.position);
    let meta = inner
        .and_then(|p| p.meta.clone())
        .or(payload.meta)
        .unwrap_or(existing.meta);

    let updated = sqlx::query_as::<_, Article>(
        r#"
        UPDATE articles
        SET title = $1, slug = $2, content = $3, description = $4, status = $5,
            category_id = $6, locale = $7, position = $8, meta = $9, updated_at = NOW()
        WHERE id = $10 AND portal_id = $11 AND account_id = $12
        RETURNING *
        "#,
    )
    .bind(&title)
    .bind(&slug)
    .bind(&content)
    .bind(description)
    .bind(status)
    .bind(category_id)
    .bind(&locale)
    .bind(position)
    .bind(meta)
    .bind(id)
    .bind(portal.id)
    .bind(account_id)
    .fetch_one(&state.db)
    .await
    .map_err(|e| {
        if let sqlx::Error::Database(db_err) = &e {
            if db_err.code().as_deref() == Some("23505") {
                return AppError::UnprocessableEntity(
                    "Article slug already exists in this portal".to_string(),
                );
            }
        }
        AppError::Database(e)
    })?;

    Ok(Json(json!({ "payload": ArticleView::from(updated) })))
}

async fn delete_article(
    State(state): State<AppState>,
    auth: AuthUser,
    Path((account_id, portal_slug, id)): Path<(i32, String, i32)>,
) -> AppResult<Json<Value>> {
    ensure_account_member(&state.db, auth.user.id, account_id).await?;
    let portal = resolve_portal(&state.db, account_id, &portal_slug).await?;
    let res = sqlx::query(
        "DELETE FROM articles WHERE id = $1 AND portal_id = $2 AND account_id = $3",
    )
    .bind(id)
    .bind(portal.id)
    .bind(account_id)
    .execute(&state.db)
    .await?;
    if res.rows_affected() == 0 {
        return Err(AppError::NotFound("Article not found".to_string()));
    }
    Ok(Json(json!({ "ok": true })))
}

// ============================================================================
// Public Help Center (/hc/{slug}*)
// ============================================================================

async fn fetch_public_portal(db: &sqlx::PgPool, slug: &str) -> AppResult<Portal> {
    sqlx::query_as::<_, Portal>(
        "SELECT * FROM portals WHERE slug = $1 AND archived = FALSE LIMIT 1",
    )
    .bind(slug)
    .fetch_optional(db)
    .await?
    .ok_or_else(|| AppError::NotFound("Portal not found".to_string()))
}

async fn public_portal_root(
    State(state): State<AppState>,
    Path(portal_slug): Path<String>,
    headers: HeaderMap,
    Query(query): Query<PublicQuery>,
) -> AppResult<Response> {
    public_portal_inner(&state, &portal_slug, None, &headers, query.format.as_deref()).await
}

async fn public_portal_locale(
    State(state): State<AppState>,
    Path((portal_slug, locale)): Path<(String, String)>,
    headers: HeaderMap,
    Query(query): Query<PublicQuery>,
) -> AppResult<Response> {
    public_portal_inner(
        &state,
        &portal_slug,
        Some(&locale),
        &headers,
        query.format.as_deref(),
    )
    .await
}

async fn public_portal_inner(
    state: &AppState,
    portal_slug: &str,
    locale: Option<&str>,
    headers: &HeaderMap,
    format_param: Option<&str>,
) -> AppResult<Response> {
    let portal = fetch_public_portal(&state.db, portal_slug).await?;
    let categories = sqlx::query_as::<_, Category>(
        r#"
        SELECT * FROM categories
        WHERE portal_id = $1 AND ($2::text IS NULL OR locale = $2)
        ORDER BY position ASC, id ASC
        "#,
    )
    .bind(portal.id)
    .bind(locale)
    .fetch_all(&state.db)
    .await?;

    let articles = sqlx::query_as::<_, Article>(
        r#"
        SELECT * FROM articles
        WHERE portal_id = $1 AND status = 1 AND ($2::text IS NULL OR locale = $2)
        ORDER BY position ASC, id ASC
        "#,
    )
    .bind(portal.id)
    .bind(locale)
    .fetch_all(&state.db)
    .await?;

    if wants_json(headers, format_param) {
        let article_views: Vec<ArticleView> = articles.into_iter().map(ArticleView::from).collect();
        return Ok(Json(json!({
            "portal": portal,
            "categories": categories,
            "articles": article_views
        }))
        .into_response());
    }

    let mut cats_html = String::new();
    for cat in &categories {
        cats_html.push_str(&format!(
            "<section><h2><a href=\"/hc/{}/categories/{}\">{}</a></h2><p>{}</p></section>",
            html_escape(&portal.slug),
            html_escape(&cat.slug),
            html_escape(&cat.name),
            html_escape(cat.description.as_deref().unwrap_or(""))
        ));
    }

    let mut arts_html = String::from("<ul>");
    for art in &articles {
        arts_html.push_str(&format!(
            "<li><a href=\"/hc/{}/articles/{}\">{}</a></li>",
            html_escape(&portal.slug),
            html_escape(&art.slug),
            html_escape(&art.title)
        ));
    }
    arts_html.push_str("</ul>");

    let html = format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><title>{}</title></head><body><h1>{}</h1><p>{}</p>{}{}</body></html>",
        html_escape(portal.page_title.as_deref().unwrap_or(&portal.name)),
        html_escape(&portal.name),
        html_escape(portal.header_text.as_deref().unwrap_or("")),
        cats_html,
        arts_html
    );

    Ok(Html(html).into_response())
}

async fn public_category_root(
    State(state): State<AppState>,
    Path((portal_slug, category_slug)): Path<(String, String)>,
    headers: HeaderMap,
    Query(query): Query<PublicQuery>,
) -> AppResult<Response> {
    public_category_inner(
        &state,
        &portal_slug,
        None,
        &category_slug,
        &headers,
        query.format.as_deref(),
    )
    .await
}

async fn public_category_locale(
    State(state): State<AppState>,
    Path((portal_slug, locale, category_slug)): Path<(String, String, String)>,
    headers: HeaderMap,
    Query(query): Query<PublicQuery>,
) -> AppResult<Response> {
    public_category_inner(
        &state,
        &portal_slug,
        Some(&locale),
        &category_slug,
        &headers,
        query.format.as_deref(),
    )
    .await
}

async fn public_category_inner(
    state: &AppState,
    portal_slug: &str,
    locale: Option<&str>,
    category_slug: &str,
    headers: &HeaderMap,
    format_param: Option<&str>,
) -> AppResult<Response> {
    let portal = fetch_public_portal(&state.db, portal_slug).await?;
    let category = sqlx::query_as::<_, Category>(
        r#"
        SELECT * FROM categories
        WHERE portal_id = $1 AND slug = $2 AND ($3::text IS NULL OR locale = $3)
        LIMIT 1
        "#,
    )
    .bind(portal.id)
    .bind(category_slug)
    .bind(locale)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| AppError::NotFound("Category not found".to_string()))?;

    let articles = sqlx::query_as::<_, Article>(
        "SELECT * FROM articles WHERE portal_id = $1 AND category_id = $2 AND status = 1 ORDER BY position ASC, id ASC",
    )
    .bind(portal.id)
    .bind(category.id)
    .fetch_all(&state.db)
    .await?;

    if wants_json(headers, format_param) {
        let article_views: Vec<ArticleView> = articles.into_iter().map(ArticleView::from).collect();
        return Ok(Json(json!({
            "portal": portal,
            "category": category,
            "articles": article_views
        }))
        .into_response());
    }

    let mut arts_html = String::from("<ul>");
    for art in &articles {
        arts_html.push_str(&format!(
            "<li><a href=\"/hc/{}/articles/{}\">{}</a></li>",
            html_escape(&portal.slug),
            html_escape(&art.slug),
            html_escape(&art.title)
        ));
    }
    arts_html.push_str("</ul>");

    let html = format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><title>{} - {}</title></head><body><h1>{}</h1><p>{}</p>{}</body></html>",
        html_escape(&category.name),
        html_escape(&portal.name),
        html_escape(&category.name),
        html_escape(category.description.as_deref().unwrap_or("")),
        arts_html
    );

    Ok(Html(html).into_response())
}

async fn public_article_root(
    State(state): State<AppState>,
    Path((portal_slug, article_slug)): Path<(String, String)>,
    headers: HeaderMap,
    Query(query): Query<PublicQuery>,
) -> AppResult<Response> {
    public_article_inner(
        &state,
        &portal_slug,
        None,
        &article_slug,
        &headers,
        query.format.as_deref(),
    )
    .await
}

async fn public_article_locale(
    State(state): State<AppState>,
    Path((portal_slug, locale, article_slug)): Path<(String, String, String)>,
    headers: HeaderMap,
    Query(query): Query<PublicQuery>,
) -> AppResult<Response> {
    public_article_inner(
        &state,
        &portal_slug,
        Some(&locale),
        &article_slug,
        &headers,
        query.format.as_deref(),
    )
    .await
}

async fn public_article_inner(
    state: &AppState,
    portal_slug: &str,
    locale: Option<&str>,
    article_slug: &str,
    headers: &HeaderMap,
    format_param: Option<&str>,
) -> AppResult<Response> {
    let portal = fetch_public_portal(&state.db, portal_slug).await?;
    let article = sqlx::query_as::<_, Article>(
        r#"
        UPDATE articles
        SET views = views + 1, updated_at = NOW()
        WHERE portal_id = $1 AND slug = $2 AND status = 1 AND ($3::text IS NULL OR locale = $3)
        RETURNING *
        "#,
    )
    .bind(portal.id)
    .bind(article_slug)
    .bind(locale)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| AppError::NotFound("Article not found".to_string()))?;

    if wants_json(headers, format_param) {
        return Ok(Json(json!({
            "portal": portal,
            "article": ArticleView::from(article)
        }))
        .into_response());
    }

    let html = format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><title>{} - {}</title></head><body><article><h1>{}</h1><div>{}</div></article></body></html>",
        html_escape(&article.title),
        html_escape(&portal.name),
        html_escape(&article.title),
        html_escape(&article.content)
    );

    Ok(Html(html).into_response())
}
