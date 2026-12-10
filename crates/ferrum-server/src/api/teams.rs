use crate::api::auth::{ensure_account_admin, ensure_account_member, AuthUser};
use crate::state::AppState;
use axum::{
    extract::{Path, State},
    routing::get,
    Json, Router,
};
use ferrum_core::{
    error::{AppError, AppResult},
    models::{
        team::Team,
        user::{AgentView, Availability, UserRole},
    },
};
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::PgPool;

pub fn router() -> Router<AppState> {
    Router::new()
        .route(
            "/api/v1/accounts/{account_id}/teams",
            get(list_teams).post(create_team),
        )
        .route(
            "/api/v1/accounts/{account_id}/teams/{id}",
            get(get_team).patch(update_team).delete(delete_team),
        )
        .route(
            "/api/v1/accounts/{account_id}/teams/{team_id}/team_members",
            get(list_team_members)
                .post(add_team_members)
                .patch(update_team_members)
                .delete(delete_team_members),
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

async fn list_teams(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(account_id): Path<i32>,
) -> AppResult<Json<Vec<Team>>> {
    ensure_account_member(&state.db, auth.user.id, account_id).await?;

    let teams = sqlx::query_as::<_, Team>(
        "SELECT * FROM teams WHERE account_id = $1 ORDER BY id ASC",
    )
    .bind(account_id)
    .fetch_all(&state.db)
    .await?;

    Ok(Json(teams))
}

#[derive(Debug, Deserialize)]
struct CreateTeamRequest {
    name: String,
    description: Option<String>,
    allow_auto_assign: Option<bool>,
    icon: Option<String>,
    icon_color: Option<String>,
}

async fn create_team(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(account_id): Path<i32>,
    Json(payload): Json<CreateTeamRequest>,
) -> AppResult<Json<Team>> {
    ensure_account_admin(&state.db, auth.user.id, account_id).await?;

    let name = payload.name.trim();
    if name.is_empty() {
        return Err(AppError::UnprocessableEntity(
            "Team name cannot be empty".to_string(),
        ));
    }

    let team = sqlx::query_as::<_, Team>(
        r#"
        INSERT INTO teams (name, description, allow_auto_assign, account_id, icon, icon_color)
        VALUES ($1, $2, $3, $4, $5, $6)
        RETURNING *
        "#,
    )
    .bind(name)
    .bind(payload.description.as_deref())
    .bind(payload.allow_auto_assign.unwrap_or(true))
    .bind(account_id)
    .bind(payload.icon.as_deref())
    .bind(payload.icon_color.as_deref())
    .fetch_one(&state.db)
    .await
    .map_err(|e| map_unique_err(e, "Team name already exists in account"))?;

    Ok(Json(team))
}

async fn get_team(
    State(state): State<AppState>,
    auth: AuthUser,
    Path((account_id, id)): Path<(i32, i32)>,
) -> AppResult<Json<Team>> {
    ensure_account_member(&state.db, auth.user.id, account_id).await?;

    let team = sqlx::query_as::<_, Team>(
        "SELECT * FROM teams WHERE id = $1 AND account_id = $2",
    )
    .bind(id)
    .bind(account_id)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| AppError::NotFound("Team not found".to_string()))?;

    Ok(Json(team))
}

#[derive(Debug, Deserialize)]
struct UpdateTeamRequest {
    name: Option<String>,
    description: Option<String>,
    allow_auto_assign: Option<bool>,
    icon: Option<String>,
    icon_color: Option<String>,
}

async fn update_team(
    State(state): State<AppState>,
    auth: AuthUser,
    Path((account_id, id)): Path<(i32, i32)>,
    Json(payload): Json<UpdateTeamRequest>,
) -> AppResult<Json<Team>> {
    ensure_account_admin(&state.db, auth.user.id, account_id).await?;

    let existing = sqlx::query_as::<_, Team>(
        "SELECT * FROM teams WHERE id = $1 AND account_id = $2",
    )
    .bind(id)
    .bind(account_id)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| AppError::NotFound("Team not found".to_string()))?;

    let new_name = match payload.name.as_deref() {
        Some(n) => {
            let trimmed = n.trim();
            if trimmed.is_empty() {
                return Err(AppError::UnprocessableEntity(
                    "Team name cannot be empty".to_string(),
                ));
            }
            trimmed.to_string()
        }
        None => existing.name.clone(),
    };

    let team = sqlx::query_as::<_, Team>(
        r#"
        UPDATE teams
        SET name = $1,
            description = $2,
            allow_auto_assign = $3,
            icon = $4,
            icon_color = $5,
            updated_at = NOW()
        WHERE id = $6 AND account_id = $7
        RETURNING *
        "#,
    )
    .bind(new_name)
    .bind(payload.description.or(existing.description))
    .bind(payload.allow_auto_assign.unwrap_or(existing.allow_auto_assign))
    .bind(payload.icon.or(existing.icon))
    .bind(payload.icon_color.or(existing.icon_color))
    .bind(id)
    .bind(account_id)
    .fetch_one(&state.db)
    .await
    .map_err(|e| map_unique_err(e, "Team name already exists in account"))?;

    Ok(Json(team))
}

async fn delete_team(
    State(state): State<AppState>,
    auth: AuthUser,
    Path((account_id, id)): Path<(i32, i32)>,
) -> AppResult<Json<Value>> {
    ensure_account_admin(&state.db, auth.user.id, account_id).await?;

    let affected = sqlx::query("DELETE FROM teams WHERE id = $1 AND account_id = $2")
        .bind(id)
        .bind(account_id)
        .execute(&state.db)
        .await?
        .rows_affected();

    if affected == 0 {
        return Err(AppError::NotFound("Team not found".to_string()));
    }

    Ok(Json(json!({ "ok": true })))
}

#[derive(sqlx::FromRow)]
struct TeamMemberRow {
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

impl From<TeamMemberRow> for AgentView {
    fn from(r: TeamMemberRow) -> Self {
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

async fn ensure_team_in_account(db: &PgPool, account_id: i32, team_id: i32) -> AppResult<()> {
    let exists: Option<i32> =
        sqlx::query_scalar("SELECT id FROM teams WHERE id = $1 AND account_id = $2")
            .bind(team_id)
            .bind(account_id)
            .fetch_optional(db)
            .await?;
    if exists.is_none() {
        return Err(AppError::NotFound("Team not found".to_string()));
    }
    Ok(())
}

async fn validate_account_users(
    db: &PgPool,
    account_id: i32,
    user_ids: &[i32],
) -> AppResult<()> {
    if user_ids.is_empty() {
        return Ok(());
    }
    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(DISTINCT user_id) FROM account_users WHERE account_id = $1 AND user_id = ANY($2)",
    )
    .bind(account_id)
    .bind(user_ids)
    .fetch_one(db)
    .await?;

    let mut unique_ids = user_ids.to_vec();
    unique_ids.sort_unstable();
    unique_ids.dedup();
    if count != unique_ids.len() as i64 {
        return Err(AppError::UnprocessableEntity(
            "One or more users do not belong to this account".to_string(),
        ));
    }
    Ok(())
}

async fn fetch_team_member_views(
    db: &PgPool,
    account_id: i32,
    team_id: i32,
) -> AppResult<Vec<AgentView>> {
    let rows = sqlx::query_as::<_, TeamMemberRow>(
        r#"
        SELECT u.id, au.account_id, au.availability, au.auto_offline, u.confirmed_at,
               u.email, u.display_name, u.name, au.role
        FROM team_members tm
        INNER JOIN account_users au ON au.user_id = tm.user_id AND au.account_id = $1
        INNER JOIN users u ON u.id = tm.user_id
        WHERE tm.team_id = $2
        ORDER BY u.id ASC
        "#,
    )
    .bind(account_id)
    .bind(team_id)
    .fetch_all(db)
    .await?;

    Ok(rows.into_iter().map(AgentView::from).collect())
}

#[derive(Debug, Deserialize)]
struct TeamMembersRequest {
    user_ids: Vec<i32>,
}

async fn list_team_members(
    State(state): State<AppState>,
    auth: AuthUser,
    Path((account_id, team_id)): Path<(i32, i32)>,
) -> AppResult<Json<Vec<AgentView>>> {
    ensure_account_member(&state.db, auth.user.id, account_id).await?;
    ensure_team_in_account(&state.db, account_id, team_id).await?;
    let members = fetch_team_member_views(&state.db, account_id, team_id).await?;
    Ok(Json(members))
}

async fn add_team_members(
    State(state): State<AppState>,
    auth: AuthUser,
    Path((account_id, team_id)): Path<(i32, i32)>,
    Json(payload): Json<TeamMembersRequest>,
) -> AppResult<Json<Vec<AgentView>>> {
    ensure_account_admin(&state.db, auth.user.id, account_id).await?;
    ensure_team_in_account(&state.db, account_id, team_id).await?;
    validate_account_users(&state.db, account_id, &payload.user_ids).await?;

    let mut tx = state.db.begin().await?;
    for uid in &payload.user_ids {
        sqlx::query(
            "INSERT INTO team_members (team_id, user_id) VALUES ($1, $2) ON CONFLICT (team_id, user_id) DO NOTHING",
        )
        .bind(team_id)
        .bind(uid)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;

    let members = fetch_team_member_views(&state.db, account_id, team_id).await?;
    Ok(Json(members))
}

async fn update_team_members(
    State(state): State<AppState>,
    auth: AuthUser,
    Path((account_id, team_id)): Path<(i32, i32)>,
    Json(payload): Json<TeamMembersRequest>,
) -> AppResult<Json<Vec<AgentView>>> {
    ensure_account_admin(&state.db, auth.user.id, account_id).await?;
    ensure_team_in_account(&state.db, account_id, team_id).await?;
    validate_account_users(&state.db, account_id, &payload.user_ids).await?;

    let mut tx = state.db.begin().await?;
    sqlx::query("DELETE FROM team_members WHERE team_id = $1")
        .bind(team_id)
        .execute(&mut *tx)
        .await?;
    for uid in &payload.user_ids {
        sqlx::query(
            "INSERT INTO team_members (team_id, user_id) VALUES ($1, $2) ON CONFLICT (team_id, user_id) DO NOTHING",
        )
        .bind(team_id)
        .bind(uid)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;

    let members = fetch_team_member_views(&state.db, account_id, team_id).await?;
    Ok(Json(members))
}

async fn delete_team_members(
    State(state): State<AppState>,
    auth: AuthUser,
    Path((account_id, team_id)): Path<(i32, i32)>,
    Json(payload): Json<TeamMembersRequest>,
) -> AppResult<Json<Value>> {
    ensure_account_admin(&state.db, auth.user.id, account_id).await?;
    ensure_team_in_account(&state.db, account_id, team_id).await?;

    sqlx::query("DELETE FROM team_members WHERE team_id = $1 AND user_id = ANY($2)")
        .bind(team_id)
        .bind(&payload.user_ids)
        .execute(&state.db)
        .await?;

    Ok(Json(json!({ "ok": true })))
}
