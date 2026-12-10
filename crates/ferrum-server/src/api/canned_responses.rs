use crate::api::auth::{ensure_account_member, AuthUser};
use crate::state::AppState;
use axum::{
    extract::{Path, Query, State},
    routing::{get, patch},
    Json, Router,
};
use ferrum_core::{
    error::{AppError, AppResult},
    models::canned_response::CannedResponse,
};
use serde::Deserialize;
use serde_json::{json, Value};

pub fn router() -> Router<AppState> {
    Router::new()
        .route(
            "/api/v1/accounts/{account_id}/canned_responses",
            get(list_canned_responses).post(create_canned_response),
        )
        .route(
            "/api/v1/accounts/{account_id}/canned_responses/{id}",
            patch(update_canned_response).delete(delete_canned_response),
        )
}

fn map_unique_err(err: sqlx::Error, msg: &str) -> AppError {
    if let sqlx::Error::Database(db_err) = &err {
        if db_err.code().as_deref() == Some("23505") {
            return AppError::UnprocessableEntity(msg.to_string());
        }
    }
    AppError::Database(err)
}

#[derive(Debug, Deserialize)]
struct SearchQuery {
    search: Option<String>,
}

async fn list_canned_responses(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(account_id): Path<i32>,
    Query(query): Query<SearchQuery>,
) -> AppResult<Json<Vec<CannedResponse>>> {
    ensure_account_member(&state.db, auth.user.id, account_id).await?;

    let rows = if let Some(q) = query.search.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let pattern = format!("%{}%", q);
        sqlx::query_as::<_, CannedResponse>(
            r#"
            SELECT * FROM canned_responses
            WHERE account_id = $1 AND (short_code ILIKE $2 OR content ILIKE $2)
            ORDER BY id ASC
            "#,
        )
        .bind(account_id)
        .bind(pattern)
        .fetch_all(&state.db)
        .await?
    } else {
        sqlx::query_as::<_, CannedResponse>(
            "SELECT * FROM canned_responses WHERE account_id = $1 ORDER BY id ASC",
        )
        .bind(account_id)
        .fetch_all(&state.db)
        .await?
    };

    Ok(Json(rows))
}

#[derive(Debug, Deserialize)]
struct CreateCannedResponseRequest {
    short_code: String,
    content: String,
}

async fn create_canned_response(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(account_id): Path<i32>,
    Json(payload): Json<CreateCannedResponseRequest>,
) -> AppResult<Json<CannedResponse>> {
    ensure_account_member(&state.db, auth.user.id, account_id).await?;

    let short_code = payload.short_code.trim();
    let content = payload.content.trim();
    if short_code.is_empty() || content.is_empty() {
        return Err(AppError::UnprocessableEntity(
            "Short code and content cannot be empty".to_string(),
        ));
    }

    let row = sqlx::query_as::<_, CannedResponse>(
        r#"
        INSERT INTO canned_responses (account_id, short_code, content)
        VALUES ($1, $2, $3)
        RETURNING *
        "#,
    )
    .bind(account_id)
    .bind(short_code)
    .bind(content)
    .fetch_one(&state.db)
    .await
    .map_err(|e| map_unique_err(e, "Short code already exists in account"))?;

    Ok(Json(row))
}

#[derive(Debug, Deserialize)]
struct UpdateCannedResponseRequest {
    short_code: Option<String>,
    content: Option<String>,
}

async fn update_canned_response(
    State(state): State<AppState>,
    auth: AuthUser,
    Path((account_id, id)): Path<(i32, i32)>,
    Json(payload): Json<UpdateCannedResponseRequest>,
) -> AppResult<Json<CannedResponse>> {
    ensure_account_member(&state.db, auth.user.id, account_id).await?;

    let existing = sqlx::query_as::<_, CannedResponse>(
        "SELECT * FROM canned_responses WHERE id = $1 AND account_id = $2",
    )
    .bind(id)
    .bind(account_id)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| AppError::NotFound("Canned response not found".to_string()))?;

    let new_short_code = match payload.short_code.as_deref() {
        Some(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                return Err(AppError::UnprocessableEntity(
                    "Short code cannot be empty".to_string(),
                ));
            }
            trimmed.to_string()
        }
        None => existing.short_code.clone(),
    };

    let new_content = match payload.content.as_deref() {
        Some(c) => {
            let trimmed = c.trim();
            if trimmed.is_empty() {
                return Err(AppError::UnprocessableEntity(
                    "Content cannot be empty".to_string(),
                ));
            }
            trimmed.to_string()
        }
        None => existing.content.clone(),
    };

    let row = sqlx::query_as::<_, CannedResponse>(
        r#"
        UPDATE canned_responses
        SET short_code = $1, content = $2, updated_at = NOW()
        WHERE id = $3 AND account_id = $4
        RETURNING *
        "#,
    )
    .bind(new_short_code)
    .bind(new_content)
    .bind(id)
    .bind(account_id)
    .fetch_one(&state.db)
    .await
    .map_err(|e| map_unique_err(e, "Short code already exists in account"))?;

    Ok(Json(row))
}

async fn delete_canned_response(
    State(state): State<AppState>,
    auth: AuthUser,
    Path((account_id, id)): Path<(i32, i32)>,
) -> AppResult<Json<Value>> {
    ensure_account_member(&state.db, auth.user.id, account_id).await?;

    let affected = sqlx::query(
        "DELETE FROM canned_responses WHERE id = $1 AND account_id = $2",
    )
    .bind(id)
    .bind(account_id)
    .execute(&state.db)
    .await?
    .rows_affected();

    if affected == 0 {
        return Err(AppError::NotFound("Canned response not found".to_string()));
    }

    Ok(Json(json!({ "ok": true })))
}
