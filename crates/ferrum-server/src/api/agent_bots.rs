use crate::api::auth::{ensure_account_admin, ensure_account_member, generate_random_hex, AuthUser};
use crate::state::AppState;
use axum::{
    extract::{Path, State},
    http::StatusCode,
    routing::{get, post},
    Json, Router,
};
use ferrum_core::{
    error::{AppError, AppResult},
    models::agent_bot::{AgentBot, AgentBotView},
};
use serde::Deserialize;
use serde_json::{json, Value};

pub fn router() -> Router<AppState> {
    Router::new()
        .route(
            "/api/v1/accounts/{account_id}/agent_bots",
            get(list_agent_bots).post(create_agent_bot),
        )
        .route(
            "/api/v1/accounts/{account_id}/agent_bots/{id}",
            get(get_agent_bot)
                .patch(update_agent_bot)
                .delete(delete_agent_bot),
        )
        .route(
            "/api/v1/accounts/{account_id}/agent_bots/{id}/reset_access_token",
            post(reset_bot_access_token),
        )
        .route(
            "/api/v1/accounts/{account_id}/inboxes/{inbox_id}/set_agent_bot",
            post(set_inbox_agent_bot),
        )
}

#[derive(Debug, Deserialize)]
struct AgentBotPayload {
    name: Option<String>,
    description: Option<String>,
    outgoing_url: Option<String>,
    #[serde(rename = "bot_type")]
    _bot_type: Option<Value>,
    bot_config: Option<Value>,
    secret: Option<String>,
    agent_bot: Option<Box<AgentBotPayload>>,
}

#[derive(Debug, Deserialize)]
struct SetAgentBotPayload {
    agent_bot: Option<i32>,
}

async fn fetch_bot_token(db: &sqlx::PgPool, bot_id: i32) -> AppResult<Option<String>> {
    let tok: Option<String> = sqlx::query_scalar(
        "SELECT token FROM access_tokens WHERE owner_type = 'AgentBot' AND owner_id = $1 LIMIT 1",
    )
    .bind(bot_id as i64)
    .fetch_optional(db)
    .await?;
    Ok(tok)
}

async fn list_agent_bots(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(account_id): Path<i32>,
) -> AppResult<Json<Vec<AgentBotView>>> {
    ensure_account_member(&state.db, auth.user.id, account_id).await?;
    let bots = sqlx::query_as::<_, AgentBot>(
        "SELECT * FROM agent_bots WHERE account_id = $1 ORDER BY id ASC",
    )
    .bind(account_id)
    .fetch_all(&state.db)
    .await?;

    let mut views = Vec::with_capacity(bots.len());
    for bot in bots {
        let tok = fetch_bot_token(&state.db, bot.id).await?;
        views.push(AgentBotView::from_bot(bot, tok));
    }
    Ok(Json(views))
}

async fn create_agent_bot(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(account_id): Path<i32>,
    Json(payload): Json<AgentBotPayload>,
) -> AppResult<(StatusCode, Json<AgentBotView>)> {
    ensure_account_admin(&state.db, auth.user.id, account_id).await?;
    let inner = payload.agent_bot.as_deref();

    let name = inner
        .and_then(|p| p.name.clone())
        .or(payload.name)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AppError::UnprocessableEntity("name is required".to_string()))?;

    let description = inner
        .and_then(|p| p.description.clone())
        .or(payload.description);
    let outgoing_url = inner
        .and_then(|p| p.outgoing_url.clone())
        .or(payload.outgoing_url);
    let bot_config = inner
        .and_then(|p| p.bot_config.clone())
        .or(payload.bot_config)
        .unwrap_or_else(|| json!({}));
    let secret = inner.and_then(|p| p.secret.clone()).or(payload.secret);

    let mut tx = state.db.begin().await?;
    let bot = sqlx::query_as::<_, AgentBot>(
        r#"
        INSERT INTO agent_bots (name, description, outgoing_url, account_id, bot_type, bot_config, secret)
        VALUES ($1, $2, $3, $4, 0, $5, $6)
        RETURNING *
        "#,
    )
    .bind(&name)
    .bind(description)
    .bind(outgoing_url)
    .bind(account_id)
    .bind(bot_config)
    .bind(secret)
    .fetch_one(&mut *tx)
    .await?;

    let token = generate_random_hex(24);
    sqlx::query(
        "INSERT INTO access_tokens (owner_type, owner_id, token) VALUES ('AgentBot', $1, $2)",
    )
    .bind(bot.id as i64)
    .bind(&token)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;

    Ok((StatusCode::CREATED, Json(AgentBotView::from_bot(bot, Some(token)))))
}

async fn get_agent_bot(
    State(state): State<AppState>,
    auth: AuthUser,
    Path((account_id, id)): Path<(i32, i32)>,
) -> AppResult<Json<AgentBotView>> {
    ensure_account_member(&state.db, auth.user.id, account_id).await?;
    let bot = sqlx::query_as::<_, AgentBot>(
        "SELECT * FROM agent_bots WHERE id = $1 AND account_id = $2",
    )
    .bind(id)
    .bind(account_id)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| AppError::NotFound("Agent bot not found".to_string()))?;

    let tok = fetch_bot_token(&state.db, bot.id).await?;
    Ok(Json(AgentBotView::from_bot(bot, tok)))
}

async fn update_agent_bot(
    State(state): State<AppState>,
    auth: AuthUser,
    Path((account_id, id)): Path<(i32, i32)>,
    Json(payload): Json<AgentBotPayload>,
) -> AppResult<Json<AgentBotView>> {
    ensure_account_admin(&state.db, auth.user.id, account_id).await?;
    let existing = sqlx::query_as::<_, AgentBot>(
        "SELECT * FROM agent_bots WHERE id = $1 AND account_id = $2",
    )
    .bind(id)
    .bind(account_id)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| AppError::NotFound("Agent bot not found".to_string()))?;

    let inner = payload.agent_bot.as_deref();
    let name = inner
        .and_then(|p| p.name.clone())
        .or(payload.name)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or(existing.name);
    let description = inner
        .and_then(|p| p.description.clone())
        .or(payload.description)
        .or(existing.description);
    let outgoing_url = inner
        .and_then(|p| p.outgoing_url.clone())
        .or(payload.outgoing_url)
        .or(existing.outgoing_url);
    let bot_config = inner
        .and_then(|p| p.bot_config.clone())
        .or(payload.bot_config)
        .unwrap_or(existing.bot_config);
    let secret = inner
        .and_then(|p| p.secret.clone())
        .or(payload.secret)
        .or(existing.secret);

    let updated = sqlx::query_as::<_, AgentBot>(
        r#"
        UPDATE agent_bots
        SET name = $1, description = $2, outgoing_url = $3, bot_config = $4, secret = $5, updated_at = NOW()
        WHERE id = $6 AND account_id = $7
        RETURNING *
        "#,
    )
    .bind(&name)
    .bind(description)
    .bind(outgoing_url)
    .bind(bot_config)
    .bind(secret)
    .bind(id)
    .bind(account_id)
    .fetch_one(&state.db)
    .await?;

    let tok = fetch_bot_token(&state.db, updated.id).await?;
    Ok(Json(AgentBotView::from_bot(updated, tok)))
}

async fn delete_agent_bot(
    State(state): State<AppState>,
    auth: AuthUser,
    Path((account_id, id)): Path<(i32, i32)>,
) -> AppResult<Json<Value>> {
    ensure_account_admin(&state.db, auth.user.id, account_id).await?;
    let mut tx = state.db.begin().await?;
    let res = sqlx::query("DELETE FROM agent_bots WHERE id = $1 AND account_id = $2")
        .bind(id)
        .bind(account_id)
        .execute(&mut *tx)
        .await?;
    if res.rows_affected() == 0 {
        return Err(AppError::NotFound("Agent bot not found".to_string()));
    }
    sqlx::query("DELETE FROM access_tokens WHERE owner_type = 'AgentBot' AND owner_id = $1")
        .bind(id as i64)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(Json(json!({ "ok": true })))
}

async fn reset_bot_access_token(
    State(state): State<AppState>,
    auth: AuthUser,
    Path((account_id, id)): Path<(i32, i32)>,
) -> AppResult<Json<AgentBotView>> {
    ensure_account_admin(&state.db, auth.user.id, account_id).await?;
    let bot = sqlx::query_as::<_, AgentBot>(
        "SELECT * FROM agent_bots WHERE id = $1 AND account_id = $2",
    )
    .bind(id)
    .bind(account_id)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| AppError::NotFound("Agent bot not found".to_string()))?;

    let new_token = generate_random_hex(24);
    let updated: Option<String> = sqlx::query_scalar(
        "UPDATE access_tokens SET token = $1, updated_at = NOW() WHERE owner_type = 'AgentBot' AND owner_id = $2 RETURNING token",
    )
    .bind(&new_token)
    .bind(bot.id as i64)
    .fetch_optional(&state.db)
    .await?;

    if updated.is_none() {
        sqlx::query(
            "INSERT INTO access_tokens (owner_type, owner_id, token) VALUES ('AgentBot', $1, $2)",
        )
        .bind(bot.id as i64)
        .bind(&new_token)
        .execute(&state.db)
        .await?;
    }

    Ok(Json(AgentBotView::from_bot(bot, Some(new_token))))
}

async fn set_inbox_agent_bot(
    State(state): State<AppState>,
    auth: AuthUser,
    Path((account_id, inbox_id)): Path<(i32, i32)>,
    Json(payload): Json<SetAgentBotPayload>,
) -> AppResult<Json<Value>> {
    ensure_account_admin(&state.db, auth.user.id, account_id).await?;
    let inbox_exists: Option<i32> = sqlx::query_scalar(
        "SELECT id FROM inboxes WHERE id = $1 AND account_id = $2",
    )
    .bind(inbox_id)
    .bind(account_id)
    .fetch_optional(&state.db)
    .await?;
    if inbox_exists.is_none() {
        return Err(AppError::NotFound("Inbox not found".to_string()));
    }

    sqlx::query("DELETE FROM agent_bot_inboxes WHERE inbox_id = $1 AND account_id = $2")
        .bind(inbox_id)
        .bind(account_id)
        .execute(&state.db)
        .await?;

    if let Some(bot_id) = payload.agent_bot {
        let bot_exists: Option<i32> = sqlx::query_scalar(
            "SELECT id FROM agent_bots WHERE id = $1 AND account_id = $2",
        )
        .bind(bot_id)
        .bind(account_id)
        .fetch_optional(&state.db)
        .await?;
        if bot_exists.is_none() {
            return Err(AppError::NotFound("Agent bot not found".to_string()));
        }
        sqlx::query(
            "INSERT INTO agent_bot_inboxes (inbox_id, agent_bot_id, status, account_id) VALUES ($1, $2, 0, $3)",
        )
        .bind(inbox_id)
        .bind(bot_id)
        .bind(account_id)
        .execute(&state.db)
        .await?;
    }

    Ok(Json(json!({ "ok": true })))
}
