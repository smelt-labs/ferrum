use crate::api::auth::{
    ensure_account_admin, ensure_account_member, generate_random_hex, hash_password, AuthUser,
};
use crate::state::AppState;
use axum::{
    extract::{Path, State},
    routing::get,
    Json, Router,
};
use ferrum_core::{
    error::{AppError, AppResult},
    models::user::{AgentView, Availability, User, UserRole},
};
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::PgPool;

pub fn router() -> Router<AppState> {
    Router::new()
        .route(
            "/api/v1/accounts/{account_id}/agents",
            get(list_agents).post(create_agent),
        )
        .route(
            "/api/v1/accounts/{account_id}/agents/{id}",
            axum::routing::patch(update_agent).delete(delete_agent),
        )
}

#[derive(sqlx::FromRow)]
struct AgentRow {
    id: i32,
    account_id: i32,
    availability: i32,
    auto_offline: bool,
    confirmed_at: Option<chrono::DateTime<chrono::Utc>>,
    email: String,
    display_name: Option<String>,
    name: String,
    role: i32,
}

impl From<AgentRow> for AgentView {
    fn from(r: AgentRow) -> Self {
        AgentView {
            id: r.id,
            account_id: r.account_id,
            availability_status: Availability::from_i32(r.availability).as_str().to_string(),
            auto_offline: r.auto_offline,
            confirmed: r.confirmed_at.is_some(),
            email: r.email,
            available_name: r.display_name.unwrap_or_else(|| r.name.clone()),
            name: r.name,
            role: UserRole::from_i32(r.role).as_str().to_string(),
            thumbnail: String::new(),
        }
    }
}

async fn fetch_agent(db: &PgPool, account_id: i32, user_id: i32) -> AppResult<Option<AgentView>> {
    let row = sqlx::query_as::<_, AgentRow>(
        r#"
        SELECT u.id, au.account_id, au.availability, au.auto_offline, u.confirmed_at,
               u.email, u.display_name, u.name, au.role
        FROM account_users au
        INNER JOIN users u ON u.id = au.user_id
        WHERE au.account_id = $1 AND u.id = $2
        "#,
    )
    .bind(account_id)
    .bind(user_id)
    .fetch_optional(db)
    .await?;
    Ok(row.map(AgentView::from))
}

async fn list_agents(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(account_id): Path<i32>,
) -> AppResult<Json<Vec<AgentView>>> {
    ensure_account_member(&state.db, auth.user.id, account_id).await?;

    let rows = sqlx::query_as::<_, AgentRow>(
        r#"
        SELECT u.id, au.account_id, au.availability, au.auto_offline, u.confirmed_at,
               u.email, u.display_name, u.name, au.role
        FROM account_users au
        INNER JOIN users u ON u.id = au.user_id
        WHERE au.account_id = $1
        ORDER BY u.id ASC
        "#,
    )
    .bind(account_id)
    .fetch_all(&state.db)
    .await?;

    Ok(Json(rows.into_iter().map(AgentView::from).collect()))
}

#[derive(Debug, Deserialize)]
struct CreateAgentRequest {
    name: String,
    email: String,
    role: Option<String>,
    password: Option<String>,
    availability: Option<String>,
    auto_offline: Option<bool>,
}

async fn create_agent(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(account_id): Path<i32>,
    Json(payload): Json<CreateAgentRequest>,
) -> AppResult<Json<AgentView>> {
    ensure_account_admin(&state.db, auth.user.id, account_id).await?;

    let name = payload.name.trim();
    let email = payload.email.trim().to_lowercase();
    if name.is_empty() || email.is_empty() || !email.contains('@') {
        return Err(AppError::UnprocessableEntity(
            "Valid name and email are required".to_string(),
        ));
    }

    let role = match payload.role.as_deref() {
        Some(r) => UserRole::from_str_opt(r)
            .ok_or_else(|| AppError::UnprocessableEntity(format!("Invalid role: {}", r)))?,
        None => UserRole::Agent,
    };

    let availability = match payload.availability.as_deref() {
        Some(a) => Availability::from_str_opt(a)
            .ok_or_else(|| AppError::UnprocessableEntity(format!("Invalid availability: {}", a)))?,
        None => Availability::Online,
    };

    let auto_offline = payload.auto_offline.unwrap_or(true);

    let mut tx = state.db.begin().await?;

    let existing_user = sqlx::query_as::<_, User>(
        "SELECT * FROM users WHERE LOWER(email) = LOWER($1) LIMIT 1",
    )
    .bind(&email)
    .fetch_optional(&mut *tx)
    .await?;

    let user_id = if let Some(u) = existing_user {
        let already_member: Option<i64> = sqlx::query_scalar(
            "SELECT id FROM account_users WHERE account_id = $1 AND user_id = $2",
        )
        .bind(account_id)
        .bind(u.id)
        .fetch_optional(&mut *tx)
        .await?;

        if already_member.is_some() {
            return Err(AppError::UnprocessableEntity(
                "User is already an agent in this account".to_string(),
            ));
        }
        u.id
    } else {
        let raw_pw = payload
            .password
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string())
            .unwrap_or_else(|| generate_random_hex(16));
        let pw_hash = hash_password(&raw_pw)?;

        let new_user = sqlx::query_as::<_, User>(
            r#"
            INSERT INTO users (provider, uid, encrypted_password, name, display_name, email, availability, confirmed_at)
            VALUES ('email', $1, $2, $3, $3, $1, $4, NOW())
            RETURNING *
            "#,
        )
        .bind(&email)
        .bind(&pw_hash)
        .bind(name)
        .bind(availability as i32)
        .fetch_one(&mut *tx)
        .await?;

        sqlx::query("INSERT INTO access_tokens (owner_type, owner_id) VALUES ('User', $1)")
            .bind(new_user.id as i64)
            .execute(&mut *tx)
            .await?;

        new_user.id
    };

    sqlx::query(
        r#"
        INSERT INTO account_users (account_id, user_id, role, inviter_id, availability, auto_offline)
        VALUES ($1, $2, $3, $4, $5, $6)
        "#,
    )
    .bind(account_id)
    .bind(user_id)
    .bind(role as i32)
    .bind(auth.user.id)
    .bind(availability as i32)
    .bind(auto_offline)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;

    let agent = fetch_agent(&state.db, account_id, user_id)
        .await?
        .ok_or_else(|| AppError::NotFound("Agent not found".to_string()))?;

    Ok(Json(agent))
}

#[derive(Debug, Deserialize)]
struct UpdateAgentRequest {
    name: Option<String>,
    role: Option<String>,
    availability: Option<String>,
    auto_offline: Option<bool>,
}

async fn update_agent(
    State(state): State<AppState>,
    auth: AuthUser,
    Path((account_id, id)): Path<(i32, i32)>,
    Json(payload): Json<UpdateAgentRequest>,
) -> AppResult<Json<AgentView>> {
    ensure_account_admin(&state.db, auth.user.id, account_id).await?;

    let existing = sqlx::query_as::<_, ferrum_core::models::user::AccountUser>(
        "SELECT * FROM account_users WHERE account_id = $1 AND user_id = $2",
    )
    .bind(account_id)
    .bind(id)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| AppError::NotFound("Agent not found in account".to_string()))?;

    let new_role = match payload.role.as_deref() {
        Some(r) => UserRole::from_str_opt(r)
            .ok_or_else(|| AppError::UnprocessableEntity(format!("Invalid role: {}", r)))?
            as i32,
        None => existing.role,
    };

    if existing.role == (UserRole::Administrator as i32)
        && new_role != (UserRole::Administrator as i32)
    {
        let admin_count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM account_users WHERE account_id = $1 AND role = 1",
        )
        .bind(account_id)
        .fetch_one(&state.db)
        .await?;
        if admin_count <= 1 {
            return Err(AppError::UnprocessableEntity(
                "Cannot demote the last administrator from the account".to_string(),
            ));
        }
    }

    let new_availability = match payload.availability.as_deref() {
        Some(a) => Availability::from_str_opt(a)
            .ok_or_else(|| AppError::UnprocessableEntity(format!("Invalid availability: {}", a)))?
            as i32,
        None => existing.availability,
    };

    let new_auto_offline = payload.auto_offline.unwrap_or(existing.auto_offline);

    sqlx::query(
        r#"
        UPDATE account_users
        SET role = $1, availability = $2, auto_offline = $3, updated_at = NOW()
        WHERE account_id = $4 AND user_id = $5
        "#,
    )
    .bind(new_role)
    .bind(new_availability)
    .bind(new_auto_offline)
    .bind(account_id)
    .bind(id)
    .execute(&state.db)
    .await?;

    if let Some(name) = payload.name.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        sqlx::query("UPDATE users SET name = $1, display_name = $1, updated_at = NOW() WHERE id = $2")
            .bind(name)
            .bind(id)
            .execute(&state.db)
            .await?;
    }

    let agent = fetch_agent(&state.db, account_id, id)
        .await?
        .ok_or_else(|| AppError::NotFound("Agent not found".to_string()))?;

    Ok(Json(agent))
}

async fn delete_agent(
    State(state): State<AppState>,
    auth: AuthUser,
    Path((account_id, id)): Path<(i32, i32)>,
) -> AppResult<Json<Value>> {
    ensure_account_admin(&state.db, auth.user.id, account_id).await?;

    if id == auth.user.id {
        let admin_count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM account_users WHERE account_id = $1 AND role = 1",
        )
        .bind(account_id)
        .fetch_one(&state.db)
        .await?;
        if admin_count <= 1 {
            return Err(AppError::UnprocessableEntity(
                "Cannot remove the last administrator from the account".to_string(),
            ));
        }
    }

    let deleted = sqlx::query("DELETE FROM account_users WHERE account_id = $1 AND user_id = $2")
        .bind(account_id)
        .bind(id)
        .execute(&state.db)
        .await?
        .rows_affected();

    if deleted == 0 {
        return Err(AppError::NotFound("Agent not found in account".to_string()));
    }

    Ok(Json(json!({ "ok": true })))
}
