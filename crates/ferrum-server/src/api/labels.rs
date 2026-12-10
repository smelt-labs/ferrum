use crate::api::auth::{ensure_account_admin, ensure_account_member, AuthUser};
use crate::state::AppState;
use axum::{
    extract::{Path, State},
    routing::get,
    Json, Router,
};
use ferrum_core::{
    error::{AppError, AppResult},
    models::label::Label,
};
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::PgPool;

pub fn router() -> Router<AppState> {
    Router::new()
        .route(
            "/api/v1/accounts/{account_id}/labels",
            get(list_labels).post(create_label),
        )
        .route(
            "/api/v1/accounts/{account_id}/labels/{id}",
            get(get_label).patch(update_label).delete(delete_label),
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

pub async fn get_entity_labels(
    db: &PgPool,
    taggable_type: &str,
    taggable_id: i64,
) -> AppResult<Vec<String>> {
    let labels: Vec<String> = sqlx::query_scalar(
        r#"
        SELECT t.name
        FROM taggings tg
        INNER JOIN tags t ON t.id = tg.tag_id
        WHERE tg.taggable_type = $1 AND tg.taggable_id = $2 AND tg.context = 'labels'
        ORDER BY tg.id ASC
        "#,
    )
    .bind(taggable_type)
    .bind(taggable_id)
    .fetch_all(db)
    .await?;

    Ok(labels)
}

pub async fn sync_entity_labels(
    db: &PgPool,
    taggable_type: &str,
    taggable_id: i64,
    labels: &[String],
) -> AppResult<Vec<String>> {
    let mut normalized = Vec::new();
    for raw in labels {
        let s = raw.trim().to_lowercase();
        if !s.is_empty() && !normalized.contains(&s) {
            normalized.push(s);
        }
    }

    let mut tx = db.begin().await?;

    sqlx::query(
        "DELETE FROM taggings WHERE taggable_type = $1 AND taggable_id = $2 AND context = 'labels'",
    )
    .bind(taggable_type)
    .bind(taggable_id)
    .execute(&mut *tx)
    .await?;

    for name in &normalized {
        let tag_id: i32 = sqlx::query_scalar(
            "INSERT INTO tags (name) VALUES ($1) ON CONFLICT (name) DO UPDATE SET name = EXCLUDED.name RETURNING id",
        )
        .bind(name)
        .fetch_one(&mut *tx)
        .await?;

        sqlx::query(
            r#"
            INSERT INTO taggings (tag_id, taggable_type, taggable_id, context)
            VALUES ($1, $2, $3, 'labels')
            ON CONFLICT (tag_id, taggable_type, taggable_id, context) DO NOTHING
            "#,
        )
        .bind(tag_id)
        .bind(taggable_type)
        .bind(taggable_id)
        .execute(&mut *tx)
        .await?;
    }

    if taggable_type == "Conversation" {
        let cached = normalized.join(",");
        sqlx::query("UPDATE conversations SET cached_label_list = $1, updated_at = NOW() WHERE id = $2")
            .bind(cached)
            .bind(taggable_id as i32)
            .execute(&mut *tx)
            .await?;
    }

    tx.commit().await?;
    Ok(normalized)
}

async fn list_labels(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(account_id): Path<i32>,
) -> AppResult<Json<Value>> {
    ensure_account_member(&state.db, auth.user.id, account_id).await?;

    let labels = sqlx::query_as::<_, Label>(
        "SELECT * FROM labels WHERE account_id = $1 ORDER BY id ASC",
    )
    .bind(account_id)
    .fetch_all(&state.db)
    .await?;

    Ok(Json(json!({ "payload": labels })))
}

#[derive(Debug, Deserialize)]
struct CreateLabelRequest {
    title: String,
    description: Option<String>,
    color: Option<String>,
    show_on_sidebar: Option<bool>,
}

async fn create_label(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(account_id): Path<i32>,
    Json(payload): Json<CreateLabelRequest>,
) -> AppResult<Json<Label>> {
    ensure_account_admin(&state.db, auth.user.id, account_id).await?;

    let title = payload.title.trim().to_lowercase();
    if title.is_empty() {
        return Err(AppError::UnprocessableEntity(
            "Label title cannot be empty".to_string(),
        ));
    }

    let label = sqlx::query_as::<_, Label>(
        r#"
        INSERT INTO labels (title, description, color, show_on_sidebar, account_id)
        VALUES ($1, $2, $3, $4, $5)
        RETURNING *
        "#,
    )
    .bind(title)
    .bind(payload.description.as_deref())
    .bind(payload.color.as_deref().unwrap_or("#1f93ff"))
    .bind(payload.show_on_sidebar.unwrap_or(true))
    .bind(account_id)
    .fetch_one(&state.db)
    .await
    .map_err(|e| map_unique_err(e, "Label title already exists in account"))?;

    Ok(Json(label))
}

async fn get_label(
    State(state): State<AppState>,
    auth: AuthUser,
    Path((account_id, id)): Path<(i32, i32)>,
) -> AppResult<Json<Label>> {
    ensure_account_member(&state.db, auth.user.id, account_id).await?;

    let label = sqlx::query_as::<_, Label>(
        "SELECT * FROM labels WHERE id = $1 AND account_id = $2",
    )
    .bind(id)
    .bind(account_id)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| AppError::NotFound("Label not found".to_string()))?;

    Ok(Json(label))
}

#[derive(Debug, Deserialize)]
struct UpdateLabelRequest {
    title: Option<String>,
    description: Option<String>,
    color: Option<String>,
    show_on_sidebar: Option<bool>,
}

async fn update_label(
    State(state): State<AppState>,
    auth: AuthUser,
    Path((account_id, id)): Path<(i32, i32)>,
    Json(payload): Json<UpdateLabelRequest>,
) -> AppResult<Json<Label>> {
    ensure_account_admin(&state.db, auth.user.id, account_id).await?;

    let existing = sqlx::query_as::<_, Label>(
        "SELECT * FROM labels WHERE id = $1 AND account_id = $2",
    )
    .bind(id)
    .bind(account_id)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| AppError::NotFound("Label not found".to_string()))?;

    let new_title = match payload.title.as_deref() {
        Some(t) => {
            let trimmed = t.trim().to_lowercase();
            if trimmed.is_empty() {
                return Err(AppError::UnprocessableEntity(
                    "Label title cannot be empty".to_string(),
                ));
            }
            trimmed
        }
        None => existing.title.clone(),
    };

    let label = sqlx::query_as::<_, Label>(
        r#"
        UPDATE labels
        SET title = $1,
            description = $2,
            color = $3,
            show_on_sidebar = $4,
            updated_at = NOW()
        WHERE id = $5 AND account_id = $6
        RETURNING *
        "#,
    )
    .bind(new_title)
    .bind(payload.description.or(existing.description))
    .bind(payload.color.unwrap_or(existing.color))
    .bind(payload.show_on_sidebar.unwrap_or(existing.show_on_sidebar))
    .bind(id)
    .bind(account_id)
    .fetch_one(&state.db)
    .await
    .map_err(|e| map_unique_err(e, "Label title already exists in account"))?;

    Ok(Json(label))
}

async fn delete_label(
    State(state): State<AppState>,
    auth: AuthUser,
    Path((account_id, id)): Path<(i32, i32)>,
) -> AppResult<Json<Value>> {
    ensure_account_admin(&state.db, auth.user.id, account_id).await?;

    let affected = sqlx::query("DELETE FROM labels WHERE id = $1 AND account_id = $2")
        .bind(id)
        .bind(account_id)
        .execute(&state.db)
        .await?
        .rows_affected();

    if affected == 0 {
        return Err(AppError::NotFound("Label not found".to_string()));
    }

    Ok(Json(json!({ "ok": true })))
}
