use crate::api::auth::{ensure_account_admin, ensure_account_member, AuthUser};
use crate::state::AppState;
use axum::{
    extract::{Path, Query, State},
    http::StatusCode,
    routing::get,
    Json, Router,
};
use ferrum_core::{
    error::{AppError, AppResult},
    models::custom_attribute_definition::{
        AttributeDisplayType, AttributeModel, CustomAttributeDefinition,
        CustomAttributeDefinitionView,
    },
};
use serde::Deserialize;
use serde_json::{json, Value};

pub fn router() -> Router<AppState> {
    Router::new()
        .route(
            "/api/v1/accounts/{account_id}/custom_attribute_definitions",
            get(list_definitions).post(create_definition),
        )
        .route(
            "/api/v1/accounts/{account_id}/custom_attribute_definitions/{id}",
            get(get_definition)
                .patch(update_definition)
                .delete(delete_definition),
        )
}

#[derive(Debug, Deserialize)]
struct ListQuery {
    attribute_model: Option<Value>,
}

#[derive(Debug, Deserialize)]
struct CustomAttrPayload {
    attribute_display_name: Option<String>,
    attribute_key: Option<String>,
    attribute_display_type: Option<Value>,
    attribute_model: Option<Value>,
    default_value: Option<String>,
    attribute_values: Option<Value>,
    attribute_description: Option<String>,
    regex_pattern: Option<String>,
    regex_cue: Option<String>,
    custom_attribute_definition: Option<Box<CustomAttrPayload>>,
}

async fn list_definitions(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(account_id): Path<i32>,
    Query(query): Query<ListQuery>,
) -> AppResult<Json<Vec<CustomAttributeDefinitionView>>> {
    ensure_account_member(&state.db, auth.user.id, account_id).await?;
    let rows = if let Some(ref model_val) = query.attribute_model {
        let model = AttributeModel::from_value(model_val).ok_or_else(|| {
            AppError::UnprocessableEntity("Invalid attribute_model".to_string())
        })?;
        sqlx::query_as::<_, CustomAttributeDefinition>(
            "SELECT * FROM custom_attribute_definitions WHERE account_id = $1 AND attribute_model = $2 ORDER BY id ASC",
        )
        .bind(account_id)
        .bind(model as i32)
        .fetch_all(&state.db)
        .await?
    } else {
        sqlx::query_as::<_, CustomAttributeDefinition>(
            "SELECT * FROM custom_attribute_definitions WHERE account_id = $1 ORDER BY id ASC",
        )
        .bind(account_id)
        .fetch_all(&state.db)
        .await?
    };

    Ok(Json(
        rows.into_iter()
            .map(CustomAttributeDefinitionView::from)
            .collect(),
    ))
}

async fn create_definition(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(account_id): Path<i32>,
    Json(payload): Json<CustomAttrPayload>,
) -> AppResult<(StatusCode, Json<CustomAttributeDefinitionView>)> {
    ensure_account_admin(&state.db, auth.user.id, account_id).await?;
    let inner = payload.custom_attribute_definition.as_deref();

    let display_name = inner
        .and_then(|p| p.attribute_display_name.clone())
        .or(payload.attribute_display_name)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            AppError::UnprocessableEntity("attribute_display_name is required".to_string())
        })?;

    let key = inner
        .and_then(|p| p.attribute_key.clone())
        .or(payload.attribute_key)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AppError::UnprocessableEntity("attribute_key is required".to_string()))?;

    let display_type = match inner
        .and_then(|p| p.attribute_display_type.clone())
        .or(payload.attribute_display_type)
    {
        Some(v) => AttributeDisplayType::from_value(&v).ok_or_else(|| {
            AppError::UnprocessableEntity("Invalid attribute_display_type".to_string())
        })?,
        None => AttributeDisplayType::Text,
    };

    let model = match inner
        .and_then(|p| p.attribute_model.clone())
        .or(payload.attribute_model)
    {
        Some(v) => AttributeModel::from_value(&v).ok_or_else(|| {
            AppError::UnprocessableEntity("Invalid attribute_model".to_string())
        })?,
        None => AttributeModel::ConversationAttribute,
    };

    let default_value = inner
        .and_then(|p| p.default_value.clone())
        .or(payload.default_value);
    let attribute_values = inner
        .and_then(|p| p.attribute_values.clone())
        .or(payload.attribute_values)
        .unwrap_or_else(|| json!([]));
    let attribute_description = inner
        .and_then(|p| p.attribute_description.clone())
        .or(payload.attribute_description);
    let regex_pattern = inner
        .and_then(|p| p.regex_pattern.clone())
        .or(payload.regex_pattern);
    let regex_cue = inner.and_then(|p| p.regex_cue.clone()).or(payload.regex_cue);

    let created = sqlx::query_as::<_, CustomAttributeDefinition>(
        r#"
        INSERT INTO custom_attribute_definitions (
            account_id, attribute_display_name, attribute_key, attribute_display_type,
            attribute_model, default_value, attribute_values, attribute_description,
            regex_pattern, regex_cue
        )
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)
        RETURNING *
        "#,
    )
    .bind(account_id)
    .bind(&display_name)
    .bind(&key)
    .bind(display_type as i32)
    .bind(model as i32)
    .bind(default_value)
    .bind(attribute_values)
    .bind(attribute_description)
    .bind(regex_pattern)
    .bind(regex_cue)
    .fetch_one(&state.db)
    .await
    .map_err(|e| {
        if let sqlx::Error::Database(db_err) = &e {
            if db_err.code().as_deref() == Some("23505") {
                return AppError::UnprocessableEntity(
                    "attribute_key already exists for this attribute_model".to_string(),
                );
            }
        }
        AppError::Database(e)
    })?;

    Ok((
        StatusCode::CREATED,
        Json(CustomAttributeDefinitionView::from(created)),
    ))
}

async fn get_definition(
    State(state): State<AppState>,
    auth: AuthUser,
    Path((account_id, id)): Path<(i32, i32)>,
) -> AppResult<Json<CustomAttributeDefinitionView>> {
    ensure_account_member(&state.db, auth.user.id, account_id).await?;
    let row = sqlx::query_as::<_, CustomAttributeDefinition>(
        "SELECT * FROM custom_attribute_definitions WHERE id = $1 AND account_id = $2",
    )
    .bind(id)
    .bind(account_id)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| AppError::NotFound("Custom attribute definition not found".to_string()))?;
    Ok(Json(CustomAttributeDefinitionView::from(row)))
}

async fn update_definition(
    State(state): State<AppState>,
    auth: AuthUser,
    Path((account_id, id)): Path<(i32, i32)>,
    Json(payload): Json<CustomAttrPayload>,
) -> AppResult<Json<CustomAttributeDefinitionView>> {
    ensure_account_admin(&state.db, auth.user.id, account_id).await?;
    let existing = sqlx::query_as::<_, CustomAttributeDefinition>(
        "SELECT * FROM custom_attribute_definitions WHERE id = $1 AND account_id = $2",
    )
    .bind(id)
    .bind(account_id)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| AppError::NotFound("Custom attribute definition not found".to_string()))?;

    let inner = payload.custom_attribute_definition.as_deref();
    let display_name = inner
        .and_then(|p| p.attribute_display_name.clone())
        .or(payload.attribute_display_name)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or(existing.attribute_display_name);
    let display_type = match inner
        .and_then(|p| p.attribute_display_type.clone())
        .or(payload.attribute_display_type)
    {
        Some(v) => AttributeDisplayType::from_value(&v).ok_or_else(|| {
            AppError::UnprocessableEntity("Invalid attribute_display_type".to_string())
        })? as i32,
        None => existing.attribute_display_type,
    };
    let default_value = inner
        .and_then(|p| p.default_value.clone())
        .or(payload.default_value)
        .or(existing.default_value);
    let attribute_values = inner
        .and_then(|p| p.attribute_values.clone())
        .or(payload.attribute_values)
        .unwrap_or(existing.attribute_values);
    let attribute_description = inner
        .and_then(|p| p.attribute_description.clone())
        .or(payload.attribute_description)
        .or(existing.attribute_description);
    let regex_pattern = inner
        .and_then(|p| p.regex_pattern.clone())
        .or(payload.regex_pattern)
        .or(existing.regex_pattern);
    let regex_cue = inner
        .and_then(|p| p.regex_cue.clone())
        .or(payload.regex_cue)
        .or(existing.regex_cue);

    let updated = sqlx::query_as::<_, CustomAttributeDefinition>(
        r#"
        UPDATE custom_attribute_definitions
        SET attribute_display_name = $1, attribute_display_type = $2, default_value = $3,
            attribute_values = $4, attribute_description = $5, regex_pattern = $6,
            regex_cue = $7, updated_at = NOW()
        WHERE id = $8 AND account_id = $9
        RETURNING *
        "#,
    )
    .bind(&display_name)
    .bind(display_type)
    .bind(default_value)
    .bind(attribute_values)
    .bind(attribute_description)
    .bind(regex_pattern)
    .bind(regex_cue)
    .bind(id)
    .bind(account_id)
    .fetch_one(&state.db)
    .await?;

    Ok(Json(CustomAttributeDefinitionView::from(updated)))
}

async fn delete_definition(
    State(state): State<AppState>,
    auth: AuthUser,
    Path((account_id, id)): Path<(i32, i32)>,
) -> AppResult<Json<Value>> {
    ensure_account_admin(&state.db, auth.user.id, account_id).await?;
    let res = sqlx::query(
        "DELETE FROM custom_attribute_definitions WHERE id = $1 AND account_id = $2",
    )
    .bind(id)
    .bind(account_id)
    .execute(&state.db)
    .await?;
    if res.rows_affected() == 0 {
        return Err(AppError::NotFound(
            "Custom attribute definition not found".to_string(),
        ));
    }
    Ok(Json(json!({ "ok": true })))
}
