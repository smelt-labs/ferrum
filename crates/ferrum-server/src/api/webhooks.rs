use crate::api::auth::{ensure_account_admin, ensure_account_member, AuthUser};
use crate::state::AppState;
use axum::{
    extract::{Path, State},
    http::StatusCode,
    routing::get,
    Json, Router,
};
use ferrum_core::{
    error::{AppError, AppResult},
    models::webhook::{Webhook, WebhookView, ALLOWED_WEBHOOK_EVENTS},
};
use serde::Deserialize;
use serde_json::{json, Value};

pub fn router() -> Router<AppState> {
    Router::new()
        .route(
            "/api/v1/accounts/{account_id}/webhooks",
            get(list_webhooks).post(create_webhook),
        )
        .route(
            "/api/v1/accounts/{account_id}/webhooks/{id}",
            get(get_webhook)
                .patch(update_webhook)
                .delete(delete_webhook),
        )
}

#[derive(Debug, Deserialize)]
struct WebhookPayload {
    url: Option<String>,
    subscriptions: Option<Vec<String>>,
    name: Option<String>,
    inbox_id: Option<i32>,
    secret: Option<String>,
    webhook: Option<Box<WebhookPayload>>,
}

fn validate_url(url: &str) -> AppResult<String> {
    let trimmed = url.trim();
    if !(trimmed.starts_with("http://") || trimmed.starts_with("https://")) {
        return Err(AppError::UnprocessableEntity(
            "Webhook URL must start with http:// or https://".to_string(),
        ));
    }
    let after_scheme = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))
        .unwrap_or("");
    let host = after_scheme.split('/').next().unwrap_or("");
    if host.is_empty() {
        return Err(AppError::UnprocessableEntity(
            "Webhook URL must include a valid host".to_string(),
        ));
    }
    Ok(trimmed.to_string())
}

fn validate_subscriptions(subs: &[String]) -> AppResult<Vec<String>> {
    if subs.is_empty() {
        return Err(AppError::UnprocessableEntity(
            "At least one subscription event is required".to_string(),
        ));
    }
    let mut normalized = Vec::with_capacity(subs.len());
    for s in subs {
        let t = s.trim();
        if !ALLOWED_WEBHOOK_EVENTS.contains(&t) {
            return Err(AppError::UnprocessableEntity(format!(
                "Invalid webhook subscription event: {}",
                t
            )));
        }
        if !normalized.iter().any(|x| x == t) {
            normalized.push(t.to_string());
        }
    }
    Ok(normalized)
}

async fn list_webhooks(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(account_id): Path<i32>,
) -> AppResult<Json<Value>> {
    ensure_account_member(&state.db, auth.user.id, account_id).await?;
    let rows = sqlx::query_as::<_, Webhook>(
        "SELECT * FROM webhooks WHERE account_id = $1 ORDER BY id ASC",
    )
    .bind(account_id)
    .fetch_all(&state.db)
    .await?;
    let views: Vec<WebhookView> = rows.into_iter().map(WebhookView::from).collect();
    Ok(Json(json!({ "payload": views })))
}

async fn create_webhook(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(account_id): Path<i32>,
    Json(payload): Json<WebhookPayload>,
) -> AppResult<(StatusCode, Json<WebhookView>)> {
    ensure_account_admin(&state.db, auth.user.id, account_id).await?;
    let inner = payload.webhook.as_deref();
    let url_raw = inner
        .and_then(|p| p.url.clone())
        .or(payload.url)
        .ok_or_else(|| AppError::UnprocessableEntity("url is required".to_string()))?;
    let url = validate_url(&url_raw)?;

    let subs_raw = inner
        .and_then(|p| p.subscriptions.clone())
        .or(payload.subscriptions)
        .ok_or_else(|| AppError::UnprocessableEntity("subscriptions are required".to_string()))?;
    let subs = validate_subscriptions(&subs_raw)?;

    let name = inner.and_then(|p| p.name.clone()).or(payload.name);
    let inbox_id = inner.and_then(|p| p.inbox_id).or(payload.inbox_id);
    let secret = inner.and_then(|p| p.secret.clone()).or(payload.secret);
    let webhook_type = if inbox_id.is_some() { 1 } else { 0 };

    if let Some(iid) = inbox_id {
        let exists: Option<i32> = sqlx::query_scalar(
            "SELECT id FROM inboxes WHERE id = $1 AND account_id = $2",
        )
        .bind(iid)
        .bind(account_id)
        .fetch_optional(&state.db)
        .await?;
        if exists.is_none() {
            return Err(AppError::UnprocessableEntity(
                "Inbox not found in account".to_string(),
            ));
        }
    }

    let created = sqlx::query_as::<_, Webhook>(
        r#"
        INSERT INTO webhooks (account_id, inbox_id, url, webhook_type, subscriptions, name, secret)
        VALUES ($1, $2, $3, $4, $5, $6, $7)
        RETURNING *
        "#,
    )
    .bind(account_id)
    .bind(inbox_id)
    .bind(&url)
    .bind(webhook_type)
    .bind(serde_json::to_value(&subs).unwrap_or_default())
    .bind(name)
    .bind(secret)
    .fetch_one(&state.db)
    .await
    .map_err(|e| {
        if let sqlx::Error::Database(db_err) = &e {
            if db_err.code().as_deref() == Some("23505") {
                return AppError::UnprocessableEntity(
                    "Webhook URL already exists for this account".to_string(),
                );
            }
        }
        AppError::Database(e)
    })?;

    Ok((StatusCode::CREATED, Json(WebhookView::from(created))))
}

async fn get_webhook(
    State(state): State<AppState>,
    auth: AuthUser,
    Path((account_id, id)): Path<(i32, i32)>,
) -> AppResult<Json<WebhookView>> {
    ensure_account_member(&state.db, auth.user.id, account_id).await?;
    let row = sqlx::query_as::<_, Webhook>(
        "SELECT * FROM webhooks WHERE id = $1 AND account_id = $2",
    )
    .bind(id)
    .bind(account_id)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| AppError::NotFound("Webhook not found".to_string()))?;
    Ok(Json(WebhookView::from(row)))
}

async fn update_webhook(
    State(state): State<AppState>,
    auth: AuthUser,
    Path((account_id, id)): Path<(i32, i32)>,
    Json(payload): Json<WebhookPayload>,
) -> AppResult<Json<WebhookView>> {
    ensure_account_admin(&state.db, auth.user.id, account_id).await?;
    let existing = sqlx::query_as::<_, Webhook>(
        "SELECT * FROM webhooks WHERE id = $1 AND account_id = $2",
    )
    .bind(id)
    .bind(account_id)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| AppError::NotFound("Webhook not found".to_string()))?;

    let inner = payload.webhook.as_deref();
    let url = match inner.and_then(|p| p.url.clone()).or(payload.url) {
        Some(u) => validate_url(&u)?,
        None => existing.url,
    };
    let subscriptions = match inner
        .and_then(|p| p.subscriptions.clone())
        .or(payload.subscriptions)
    {
        Some(s) => serde_json::to_value(validate_subscriptions(&s)?).unwrap_or_default(),
        None => existing.subscriptions,
    };
    let name = inner.and_then(|p| p.name.clone()).or(payload.name).or(existing.name);
    let secret = inner.and_then(|p| p.secret.clone()).or(payload.secret).or(existing.secret);

    let updated = sqlx::query_as::<_, Webhook>(
        r#"
        UPDATE webhooks
        SET url = $1, subscriptions = $2, name = $3, secret = $4, updated_at = NOW()
        WHERE id = $5 AND account_id = $6
        RETURNING *
        "#,
    )
    .bind(&url)
    .bind(subscriptions)
    .bind(name)
    .bind(secret)
    .bind(id)
    .bind(account_id)
    .fetch_one(&state.db)
    .await
    .map_err(|e| {
        if let sqlx::Error::Database(db_err) = &e {
            if db_err.code().as_deref() == Some("23505") {
                return AppError::UnprocessableEntity(
                    "Webhook URL already exists for this account".to_string(),
                );
            }
        }
        AppError::Database(e)
    })?;

    Ok(Json(WebhookView::from(updated)))
}

async fn delete_webhook(
    State(state): State<AppState>,
    auth: AuthUser,
    Path((account_id, id)): Path<(i32, i32)>,
) -> AppResult<Json<Value>> {
    ensure_account_admin(&state.db, auth.user.id, account_id).await?;
    let res = sqlx::query("DELETE FROM webhooks WHERE id = $1 AND account_id = $2")
        .bind(id)
        .bind(account_id)
        .execute(&state.db)
        .await?;
    if res.rows_affected() == 0 {
        return Err(AppError::NotFound("Webhook not found".to_string()));
    }
    Ok(Json(json!({ "ok": true })))
}
