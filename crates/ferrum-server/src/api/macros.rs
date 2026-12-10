use crate::api::auth::{ensure_account_member, AuthUser};
use crate::services::automation::{execute_actions, validate_actions};
use crate::state::AppState;
use axum::{
    extract::{Path, State},
    http::StatusCode,
    routing::{get, post},
    Json, Router,
};
use ferrum_core::{
    error::{AppError, AppResult},
    models::{
        automation_rule::AutomationAction,
        conversation::Conversation,
        macro_rule::{Macro, MacroView, MacroVisibility},
        user::UserRole,
    },
};
use serde::Deserialize;
use serde_json::{json, Value};

pub fn router() -> Router<AppState> {
    Router::new()
        .route(
            "/api/v1/accounts/{account_id}/macros",
            get(list_macros).post(create_macro),
        )
        .route(
            "/api/v1/accounts/{account_id}/macros/{id}",
            get(get_macro).patch(update_macro).delete(delete_macro),
        )
        .route(
            "/api/v1/accounts/{account_id}/macros/{id}/execute",
            post(execute_macro),
        )
}

#[derive(Debug, Deserialize)]
struct MacroPayload {
    name: Option<String>,
    visibility: Option<Value>,
    actions: Option<Vec<AutomationAction>>,
    #[serde(rename = "macro")]
    macro_obj: Option<Box<MacroPayload>>,
}

#[derive(Debug, Deserialize)]
struct ExecuteMacroPayload {
    conversation_ids: Vec<i32>,
}

async fn list_macros(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(account_id): Path<i32>,
) -> AppResult<Json<Value>> {
    ensure_account_member(&state.db, auth.user.id, account_id).await?;
    let rows = sqlx::query_as::<_, Macro>(
        "SELECT * FROM macros WHERE account_id = $1 AND (visibility = 1 OR created_by_id = $2) ORDER BY id ASC",
    )
    .bind(account_id)
    .bind(auth.user.id)
    .fetch_all(&state.db)
    .await?;
    let views: Vec<MacroView> = rows.into_iter().map(MacroView::from).collect();
    Ok(Json(json!({ "payload": views })))
}

async fn create_macro(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(account_id): Path<i32>,
    Json(payload): Json<MacroPayload>,
) -> AppResult<(StatusCode, Json<Value>)> {
    let au = ensure_account_member(&state.db, auth.user.id, account_id).await?;
    let inner = payload.macro_obj.as_deref();

    let name = inner
        .and_then(|p| p.name.clone())
        .or(payload.name)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AppError::UnprocessableEntity("name is required".to_string()))?;

    let vis = match inner.and_then(|p| p.visibility.clone()).or(payload.visibility) {
        Some(v) => MacroVisibility::from_value(&v)
            .ok_or_else(|| AppError::UnprocessableEntity("Invalid visibility".to_string()))?,
        None => MacroVisibility::Personal,
    };

    if vis == MacroVisibility::Global && UserRole::from_i32(au.role) != UserRole::Administrator {
        return Err(AppError::Forbidden(
            "Only administrators can create global macros".to_string(),
        ));
    }

    let actions = inner
        .and_then(|p| p.actions.clone())
        .or(payload.actions)
        .ok_or_else(|| AppError::UnprocessableEntity("actions are required".to_string()))?;
    validate_actions(&actions)?;

    let created = sqlx::query_as::<_, Macro>(
        r#"
        INSERT INTO macros (account_id, name, visibility, created_by_id, updated_by_id, actions)
        VALUES ($1, $2, $3, $4, $4, $5)
        RETURNING *
        "#,
    )
    .bind(account_id)
    .bind(&name)
    .bind(vis as i32)
    .bind(auth.user.id)
    .bind(serde_json::to_value(&actions).unwrap_or_default())
    .fetch_one(&state.db)
    .await?;

    Ok((
        StatusCode::CREATED,
        Json(json!({ "payload": MacroView::from(created) })),
    ))
}

async fn get_macro(
    State(state): State<AppState>,
    auth: AuthUser,
    Path((account_id, id)): Path<(i32, i32)>,
) -> AppResult<Json<Value>> {
    ensure_account_member(&state.db, auth.user.id, account_id).await?;
    let row = sqlx::query_as::<_, Macro>(
        "SELECT * FROM macros WHERE id = $1 AND account_id = $2",
    )
    .bind(id)
    .bind(account_id)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| AppError::NotFound("Macro not found".to_string()))?;

    if row.visibility == 0 && row.created_by_id != Some(auth.user.id) {
        return Err(AppError::Forbidden("Access denied to personal macro".to_string()));
    }

    Ok(Json(json!({ "payload": MacroView::from(row) })))
}

async fn update_macro(
    State(state): State<AppState>,
    auth: AuthUser,
    Path((account_id, id)): Path<(i32, i32)>,
    Json(payload): Json<MacroPayload>,
) -> AppResult<Json<Value>> {
    let au = ensure_account_member(&state.db, auth.user.id, account_id).await?;
    let existing = sqlx::query_as::<_, Macro>(
        "SELECT * FROM macros WHERE id = $1 AND account_id = $2",
    )
    .bind(id)
    .bind(account_id)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| AppError::NotFound("Macro not found".to_string()))?;

    let is_admin = UserRole::from_i32(au.role) == UserRole::Administrator;
    if existing.visibility == 1 && !is_admin {
        return Err(AppError::Forbidden(
            "Only administrators can modify global macros".to_string(),
        ));
    }
    if existing.visibility == 0 && existing.created_by_id != Some(auth.user.id) && !is_admin {
        return Err(AppError::Forbidden("Cannot modify another user's macro".to_string()));
    }

    let inner = payload.macro_obj.as_deref();
    let name = inner
        .and_then(|p| p.name.clone())
        .or(payload.name)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or(existing.name);

    let vis = match inner.and_then(|p| p.visibility.clone()).or(payload.visibility) {
        Some(v) => {
            let parsed = MacroVisibility::from_value(&v)
                .ok_or_else(|| AppError::UnprocessableEntity("Invalid visibility".to_string()))?;
            if parsed == MacroVisibility::Global && !is_admin {
                return Err(AppError::Forbidden(
                    "Only administrators can set global visibility".to_string(),
                ));
            }
            parsed as i32
        }
        None => existing.visibility,
    };

    let actions = match inner.and_then(|p| p.actions.clone()).or(payload.actions) {
        Some(a) => {
            validate_actions(&a)?;
            serde_json::to_value(&a).unwrap_or_default()
        }
        None => existing.actions,
    };

    let updated = sqlx::query_as::<_, Macro>(
        r#"
        UPDATE macros
        SET name = $1, visibility = $2, updated_by_id = $3, actions = $4, updated_at = NOW()
        WHERE id = $5 AND account_id = $6
        RETURNING *
        "#,
    )
    .bind(&name)
    .bind(vis)
    .bind(auth.user.id)
    .bind(actions)
    .bind(id)
    .bind(account_id)
    .fetch_one(&state.db)
    .await?;

    Ok(Json(json!({ "payload": MacroView::from(updated) })))
}

async fn delete_macro(
    State(state): State<AppState>,
    auth: AuthUser,
    Path((account_id, id)): Path<(i32, i32)>,
) -> AppResult<Json<Value>> {
    let au = ensure_account_member(&state.db, auth.user.id, account_id).await?;
    let existing = sqlx::query_as::<_, Macro>(
        "SELECT * FROM macros WHERE id = $1 AND account_id = $2",
    )
    .bind(id)
    .bind(account_id)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| AppError::NotFound("Macro not found".to_string()))?;

    let is_admin = UserRole::from_i32(au.role) == UserRole::Administrator;
    if existing.visibility == 1 && !is_admin {
        return Err(AppError::Forbidden(
            "Only administrators can delete global macros".to_string(),
        ));
    }
    if existing.visibility == 0 && existing.created_by_id != Some(auth.user.id) && !is_admin {
        return Err(AppError::Forbidden("Cannot delete another user's macro".to_string()));
    }

    sqlx::query("DELETE FROM macros WHERE id = $1 AND account_id = $2")
        .bind(id)
        .bind(account_id)
        .execute(&state.db)
        .await?;

    Ok(Json(json!({ "ok": true })))
}

async fn execute_macro(
    State(state): State<AppState>,
    auth: AuthUser,
    Path((account_id, id)): Path<(i32, i32)>,
    Json(payload): Json<ExecuteMacroPayload>,
) -> AppResult<Json<Value>> {
    ensure_account_member(&state.db, auth.user.id, account_id).await?;
    let macro_row = sqlx::query_as::<_, Macro>(
        "SELECT * FROM macros WHERE id = $1 AND account_id = $2",
    )
    .bind(id)
    .bind(account_id)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| AppError::NotFound("Macro not found".to_string()))?;

    if macro_row.visibility == 0 && macro_row.created_by_id != Some(auth.user.id) {
        return Err(AppError::Forbidden("Access denied to personal macro".to_string()));
    }

    let actions: Vec<AutomationAction> =
        serde_json::from_value(macro_row.actions.clone()).unwrap_or_default();

    if payload.conversation_ids.is_empty() {
        return Ok(Json(json!({ "ok": true, "executed": 0 })));
    }

    let convs = sqlx::query_as::<_, Conversation>(
        "SELECT * FROM conversations WHERE account_id = $1 AND display_id = ANY($2)",
    )
    .bind(account_id)
    .bind(&payload.conversation_ids)
    .fetch_all(&state.db)
    .await?;

    let mut count = 0usize;
    for conv in &convs {
        execute_actions(&state, account_id, conv, &actions, Some(auth.user.id)).await?;
        count += 1;
    }

    Ok(Json(json!({ "ok": true, "executed": count })))
}
