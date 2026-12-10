use crate::api::auth::{ensure_account_admin, ensure_account_member, AuthUser};
use crate::services::automation::{validate_actions, validate_conditions};
use crate::state::AppState;
use axum::{
    extract::{Path, State},
    http::StatusCode,
    routing::{get, post},
    Json, Router,
};
use ferrum_core::{
    error::{AppError, AppResult},
    models::automation_rule::{
        AutomationAction, AutomationCondition, AutomationRule, AutomationRuleView,
        ALLOWED_AUTOMATION_EVENTS,
    },
};
use serde::Deserialize;
use serde_json::{json, Value};

pub fn router() -> Router<AppState> {
    Router::new()
        .route(
            "/api/v1/accounts/{account_id}/automation_rules",
            get(list_rules).post(create_rule),
        )
        .route(
            "/api/v1/accounts/{account_id}/automation_rules/{id}",
            get(get_rule).patch(update_rule).delete(delete_rule),
        )
        .route(
            "/api/v1/accounts/{account_id}/automation_rules/{id}/clone",
            post(clone_rule),
        )
}

#[derive(Debug, Deserialize)]
struct AutomationRulePayload {
    name: Option<String>,
    description: Option<String>,
    event_name: Option<String>,
    conditions: Option<Vec<AutomationCondition>>,
    actions: Option<Vec<AutomationAction>>,
    active: Option<bool>,
    execution_delay: Option<i32>,
    automation_rule: Option<Box<AutomationRulePayload>>,
}

fn validate_event_name(ev: &str) -> AppResult<String> {
    let t = ev.trim();
    if !ALLOWED_AUTOMATION_EVENTS.contains(&t) {
        return Err(AppError::UnprocessableEntity(format!(
            "Unsupported automation event_name: {}",
            t
        )));
    }
    Ok(t.to_string())
}

fn validate_execution_delay(delay: Option<i32>) -> AppResult<Option<i32>> {
    if let Some(d) = delay {
        if !(10..=43200).contains(&d) {
            return Err(AppError::UnprocessableEntity(
                "execution_delay must be between 10 and 43200 minutes".to_string(),
            ));
        }
    }
    Ok(delay)
}

async fn list_rules(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(account_id): Path<i32>,
) -> AppResult<Json<Value>> {
    ensure_account_member(&state.db, auth.user.id, account_id).await?;
    let rows = sqlx::query_as::<_, AutomationRule>(
        "SELECT * FROM automation_rules WHERE account_id = $1 ORDER BY id ASC",
    )
    .bind(account_id)
    .fetch_all(&state.db)
    .await?;
    let views: Vec<AutomationRuleView> = rows.into_iter().map(AutomationRuleView::from).collect();
    Ok(Json(json!({ "payload": views })))
}

async fn create_rule(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(account_id): Path<i32>,
    Json(payload): Json<AutomationRulePayload>,
) -> AppResult<(StatusCode, Json<Value>)> {
    ensure_account_admin(&state.db, auth.user.id, account_id).await?;
    let inner = payload.automation_rule.as_deref();
    let name = inner
        .and_then(|p| p.name.clone())
        .or(payload.name)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AppError::UnprocessableEntity("name is required".to_string()))?;

    let description = inner
        .and_then(|p| p.description.clone())
        .or(payload.description);
    let event_raw = inner
        .and_then(|p| p.event_name.clone())
        .or(payload.event_name)
        .ok_or_else(|| AppError::UnprocessableEntity("event_name is required".to_string()))?;
    let event_name = validate_event_name(&event_raw)?;

    let conditions = inner
        .and_then(|p| p.conditions.clone())
        .or(payload.conditions)
        .ok_or_else(|| AppError::UnprocessableEntity("conditions are required".to_string()))?;
    validate_conditions(&conditions)?;

    let actions = inner
        .and_then(|p| p.actions.clone())
        .or(payload.actions)
        .ok_or_else(|| AppError::UnprocessableEntity("actions are required".to_string()))?;
    validate_actions(&actions)?;

    let active = inner.and_then(|p| p.active).or(payload.active).unwrap_or(true);
    let execution_delay = validate_execution_delay(
        inner
            .and_then(|p| p.execution_delay)
            .or(payload.execution_delay),
    )?;

    let created = sqlx::query_as::<_, AutomationRule>(
        r#"
        INSERT INTO automation_rules (
            account_id, name, description, event_name, conditions, actions, active, execution_delay
        )
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
        RETURNING *
        "#,
    )
    .bind(account_id)
    .bind(&name)
    .bind(description)
    .bind(&event_name)
    .bind(serde_json::to_value(&conditions).unwrap_or_default())
    .bind(serde_json::to_value(&actions).unwrap_or_default())
    .bind(active)
    .bind(execution_delay)
    .fetch_one(&state.db)
    .await?;

    Ok((
        StatusCode::CREATED,
        Json(json!({ "payload": AutomationRuleView::from(created) })),
    ))
}

async fn get_rule(
    State(state): State<AppState>,
    auth: AuthUser,
    Path((account_id, id)): Path<(i32, i32)>,
) -> AppResult<Json<Value>> {
    ensure_account_member(&state.db, auth.user.id, account_id).await?;
    let row = sqlx::query_as::<_, AutomationRule>(
        "SELECT * FROM automation_rules WHERE id = $1 AND account_id = $2",
    )
    .bind(id)
    .bind(account_id)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| AppError::NotFound("Automation rule not found".to_string()))?;
    Ok(Json(json!({ "payload": AutomationRuleView::from(row) })))
}

async fn update_rule(
    State(state): State<AppState>,
    auth: AuthUser,
    Path((account_id, id)): Path<(i32, i32)>,
    Json(payload): Json<AutomationRulePayload>,
) -> AppResult<Json<Value>> {
    ensure_account_admin(&state.db, auth.user.id, account_id).await?;
    let existing = sqlx::query_as::<_, AutomationRule>(
        "SELECT * FROM automation_rules WHERE id = $1 AND account_id = $2",
    )
    .bind(id)
    .bind(account_id)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| AppError::NotFound("Automation rule not found".to_string()))?;

    let inner = payload.automation_rule.as_deref();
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
    let event_name = match inner.and_then(|p| p.event_name.clone()).or(payload.event_name) {
        Some(ev) => validate_event_name(&ev)?,
        None => existing.event_name,
    };
    let conditions = match inner.and_then(|p| p.conditions.clone()).or(payload.conditions) {
        Some(c) => {
            validate_conditions(&c)?;
            serde_json::to_value(&c).unwrap_or_default()
        }
        None => existing.conditions,
    };
    let actions = match inner.and_then(|p| p.actions.clone()).or(payload.actions) {
        Some(a) => {
            validate_actions(&a)?;
            serde_json::to_value(&a).unwrap_or_default()
        }
        None => existing.actions,
    };
    let active = inner
        .and_then(|p| p.active)
        .or(payload.active)
        .unwrap_or(existing.active);
    let execution_delay = match inner.and_then(|p| p.execution_delay).or(payload.execution_delay) {
        Some(d) => validate_execution_delay(Some(d))?,
        None => existing.execution_delay,
    };

    let updated = sqlx::query_as::<_, AutomationRule>(
        r#"
        UPDATE automation_rules
        SET name = $1, description = $2, event_name = $3, conditions = $4,
            actions = $5, active = $6, execution_delay = $7, updated_at = NOW()
        WHERE id = $8 AND account_id = $9
        RETURNING *
        "#,
    )
    .bind(&name)
    .bind(description)
    .bind(&event_name)
    .bind(conditions)
    .bind(actions)
    .bind(active)
    .bind(execution_delay)
    .bind(id)
    .bind(account_id)
    .fetch_one(&state.db)
    .await?;

    Ok(Json(json!({ "payload": AutomationRuleView::from(updated) })))
}

async fn delete_rule(
    State(state): State<AppState>,
    auth: AuthUser,
    Path((account_id, id)): Path<(i32, i32)>,
) -> AppResult<Json<Value>> {
    ensure_account_admin(&state.db, auth.user.id, account_id).await?;
    let res = sqlx::query("DELETE FROM automation_rules WHERE id = $1 AND account_id = $2")
        .bind(id)
        .bind(account_id)
        .execute(&state.db)
        .await?;
    if res.rows_affected() == 0 {
        return Err(AppError::NotFound("Automation rule not found".to_string()));
    }
    Ok(Json(json!({ "ok": true })))
}

async fn clone_rule(
    State(state): State<AppState>,
    auth: AuthUser,
    Path((account_id, id)): Path<(i32, i32)>,
) -> AppResult<(StatusCode, Json<Value>)> {
    ensure_account_admin(&state.db, auth.user.id, account_id).await?;
    let existing = sqlx::query_as::<_, AutomationRule>(
        "SELECT * FROM automation_rules WHERE id = $1 AND account_id = $2",
    )
    .bind(id)
    .bind(account_id)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| AppError::NotFound("Automation rule not found".to_string()))?;

    let cloned_name = format!("{} (Copy)", existing.name);
    let cloned = sqlx::query_as::<_, AutomationRule>(
        r#"
        INSERT INTO automation_rules (
            account_id, name, description, event_name, conditions, actions, active, execution_delay
        )
        VALUES ($1, $2, $3, $4, $5, $6, FALSE, $7)
        RETURNING *
        "#,
    )
    .bind(account_id)
    .bind(&cloned_name)
    .bind(existing.description)
    .bind(existing.event_name)
    .bind(existing.conditions)
    .bind(existing.actions)
    .bind(existing.execution_delay)
    .fetch_one(&state.db)
    .await?;

    Ok((
        StatusCode::CREATED,
        Json(json!({ "payload": AutomationRuleView::from(cloned) })),
    ))
}
