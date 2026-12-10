use crate::state::AppState;
use argon2::{
    password_hash::{rand_core::OsRng, PasswordHash, PasswordHasher, PasswordVerifier, SaltString},
    Argon2,
};
use axum::{
    extract::{FromRequestParts, State},
    http::{header, request::Parts, HeaderMap, HeaderValue, Method, StatusCode},
    response::{IntoResponse, Response},
    routing::{delete, get, post, put},
    Json, Router,
};
use chrono::{Duration, Utc};
use ferrum_core::{
    error::{AppError, AppResult},
    models::{
        account::AccountMembership,
        agent_bot::AgentBot,
        user::{AccountUser, Availability, User, UserProfile, UserRole},
    },
};
use jsonwebtoken::{decode, encode, DecodingKey, EncodingKey, Header, Validation};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::PgPool;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/auth/status", get(auth_status))
        .route("/api/auth/setup", post(auth_setup))
        .route("/auth/sign_in", post(sign_in))
        .route("/auth/sign_out", delete(sign_out))
        .route("/api/v1/profile", get(get_profile).patch(update_profile))
        .route("/api/v1/profile/availability", post(update_availability))
        .route("/api/v1/profile/reset_access_token", post(reset_access_token))
        .route("/api/v1/profile/set_active_account", put(set_active_account))
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Claims {
    pub sub: i32,
    pub email: String,
    pub exp: usize,
    #[serde(default)]
    pub jti: String,
}

#[derive(Debug, Clone)]
pub struct AuthUser {
    pub user: User,
    pub bot: Option<AgentBot>,
}

fn token_hash_matches(tokens: &Value, client_id: &str, expected_hash: &str) -> bool {
    tokens
        .get(client_id)
        .and_then(|c| c.get("token_hash"))
        .and_then(|v| v.as_str())
        .is_some_and(|stored| stored == expected_hash)
}

fn synthetic_bot_user(bot: &AgentBot) -> User {
    User {
        id: 0,
        provider: "agent_bot".to_string(),
        uid: format!("bot:{}", bot.id),
        encrypted_password: String::new(),
        name: bot.name.clone(),
        display_name: Some(bot.name.clone()),
        email: format!("bot-{}@ferrum.local", bot.id),
        tokens: json!({}),
        pubsub_token: String::new(),
        availability: 0,
        ui_settings: json!({}),
        custom_attributes: json!({}),
        user_type: Some("AgentBot".to_string()),
        message_signature: None,
        confirmed_at: None,
        created_at: bot.created_at,
        updated_at: bot.updated_at,
    }
}

fn is_bot_accessible_endpoint(method: &Method, path: &str, bot: &AgentBot) -> bool {
    let Some(rest) = path.strip_prefix("/api/v1/accounts/") else {
        return false;
    };
    let parts: Vec<&str> = rest.split('/').filter(|s| !s.is_empty()).collect();
    if parts.is_empty() {
        return false;
    }
    let Ok(aid) = parts[0].parse::<i32>() else {
        return false;
    };
    if let Some(bot_acct) = bot.account_id {
        if bot_acct != aid {
            return false;
        }
    }

    match parts.as_slice() {
        [_, "conversations"] => *method == Method::POST,
        [_, "conversations", _did] => *method == Method::GET || *method == Method::PATCH,
        [_, "conversations", _did, "messages"] => *method == Method::POST,
        [_, "conversations", _did, "toggle_status"]
        | [_, "conversations", _did, "toggle_typing_status"]
        | [_, "conversations", _did, "toggle_priority"]
        | [_, "conversations", _did, "custom_attributes"]
        | [_, "conversations", _did, "assignments"] => *method == Method::POST,
        [_, "conversations", _did, "labels"] => *method == Method::GET || *method == Method::POST,
        _ => false,
    }
}

impl FromRequestParts<AppState> for AuthUser {
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Self::Rejection> {
        let headers = &parts.headers;

        // 1. Check Authorization: Bearer <token>
        if let Some(auth_val) = headers
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
        {
            if let Some(token) = auth_val
                .strip_prefix("Bearer ")
                .or_else(|| auth_val.strip_prefix("bearer "))
            {
                let token = token.trim();
                if let Ok(token_data) = decode::<Claims>(
                    token,
                    &DecodingKey::from_secret(state.config.jwt_secret.as_bytes()),
                    &Validation::default(),
                ) {
                    if let Some(user) = find_user_by_id(&state.db, token_data.claims.sub).await? {
                        let expected_hash = sha256_hex(token);
                        if token_data.claims.jti.is_empty()
                            || token_hash_matches(&user.tokens, &token_data.claims.jti, &expected_hash)
                        {
                            return Ok(AuthUser { user, bot: None });
                        }
                    }
                    return Err(AppError::Unauthorized(
                        "Invalid or revoked authentication token".to_string(),
                    ));
                }
                if let Some(user) = find_user_by_access_token(&state.db, token).await? {
                    return Ok(AuthUser { user, bot: None });
                }
                if let Some(bot) = find_bot_by_access_token(&state.db, token).await? {
                    if !is_bot_accessible_endpoint(&parts.method, parts.uri.path(), &bot) {
                        return Err(AppError::Unauthorized(
                            "Access to this endpoint is not authorized for bots".to_string(),
                        ));
                    }
                    let user = synthetic_bot_user(&bot);
                    return Ok(AuthUser {
                        user,
                        bot: Some(bot),
                    });
                }
            }
        }

        // 2. Check api_access_token header
        if let Some(api_token) = headers
            .get("api_access_token")
            .and_then(|v| v.to_str().ok())
        {
            let trimmed = api_token.trim();
            if let Some(user) = find_user_by_access_token(&state.db, trimmed).await? {
                return Ok(AuthUser { user, bot: None });
            }
            if let Some(bot) = find_bot_by_access_token(&state.db, trimmed).await? {
                if !is_bot_accessible_endpoint(&parts.method, parts.uri.path(), &bot) {
                    return Err(AppError::Unauthorized(
                        "Access to this endpoint is not authorized for bots".to_string(),
                    ));
                }
                let user = synthetic_bot_user(&bot);
                return Ok(AuthUser {
                    user,
                    bot: Some(bot),
                });
            }
        }

        // 3. Check DeviseTokenAuth headers: access-token, client, uid
        let access_token = headers.get("access-token").and_then(|v| v.to_str().ok());
        let client = headers.get("client").and_then(|v| v.to_str().ok());
        let uid = headers.get("uid").and_then(|v| v.to_str().ok());

        if let (Some(token), Some(client_id), Some(uid_val)) = (access_token, client, uid) {
            let token = token.trim();
            let client_id = client_id.trim();
            let uid_val = uid_val.trim();
            let expected_hash = sha256_hex(token);

            if let Ok(token_data) = decode::<Claims>(
                token,
                &DecodingKey::from_secret(state.config.jwt_secret.as_bytes()),
                &Validation::default(),
            ) {
                if let Some(user) = find_user_by_id(&state.db, token_data.claims.sub).await? {
                    if (user.uid.eq_ignore_ascii_case(uid_val)
                        || user.email.eq_ignore_ascii_case(uid_val))
                        && token_hash_matches(&user.tokens, client_id, &expected_hash)
                    {
                        return Ok(AuthUser { user, bot: None });
                    }
                }
            } else if let Some(user) = find_user_by_email_or_uid(&state.db, uid_val).await? {
                if token_hash_matches(&user.tokens, client_id, &expected_hash) {
                    return Ok(AuthUser { user, bot: None });
                }
            }
        }

        Err(AppError::Unauthorized("Invalid or missing authentication credentials".to_string()))
    }
}

pub fn hash_password(password: &str) -> AppResult<String> {
    let salt = SaltString::generate(&mut OsRng);
    let argon2 = Argon2::default();
    argon2
        .hash_password(password.as_bytes(), &salt)
        .map(|h| h.to_string())
        .map_err(|e| AppError::Internal(anyhow::anyhow!("Password hashing failed: {}", e)))
}

pub fn verify_password(password: &str, hash: &str) -> bool {
    let Ok(parsed) = PasswordHash::new(hash) else {
        return false;
    };
    Argon2::default()
        .verify_password(password.as_bytes(), &parsed)
        .is_ok()
}

pub fn generate_random_hex(bytes_len: usize) -> String {
    let mut bytes = vec![0u8; bytes_len];
    rand::thread_rng().fill_bytes(&mut bytes);
    bytes.iter().map(|b| format!("{:02x}", b)).collect()
}

fn sha256_hex(input: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(input.as_bytes());
    let result = hasher.finalize();
    result.iter().map(|b| format!("{:02x}", b)).collect()
}

fn issue_jwt(user: &User, secret: &str, client_id: &str) -> AppResult<(String, usize)> {
    let exp = (Utc::now() + Duration::days(30)).timestamp() as usize;
    let claims = Claims {
        sub: user.id,
        email: user.email.clone(),
        exp,
        jti: client_id.to_string(),
    };
    let token = encode(
        &Header::default(),
        &claims,
        &EncodingKey::from_secret(secret.as_bytes()),
    )
    .map_err(|e| AppError::Internal(anyhow::anyhow!("JWT encode failed: {}", e)))?;
    Ok((token, exp))
}

async fn find_user_by_id(db: &PgPool, id: i32) -> AppResult<Option<User>> {
    let user = sqlx::query_as::<_, User>("SELECT * FROM users WHERE id = $1")
        .bind(id)
        .fetch_optional(db)
        .await?;
    Ok(user)
}

async fn find_user_by_email_or_uid(db: &PgPool, email_or_uid: &str) -> AppResult<Option<User>> {
    let user = sqlx::query_as::<_, User>(
        "SELECT * FROM users WHERE LOWER(email) = LOWER($1) OR LOWER(uid) = LOWER($1) LIMIT 1",
    )
    .bind(email_or_uid)
    .fetch_optional(db)
    .await?;
    Ok(user)
}

async fn find_user_by_access_token(db: &PgPool, token: &str) -> AppResult<Option<User>> {
    let user = sqlx::query_as::<_, User>(
        r#"
        SELECT u.* FROM users u
        INNER JOIN access_tokens t ON t.owner_id = u.id
        WHERE t.owner_type = 'User' AND t.token = $1
        LIMIT 1
        "#,
    )
    .bind(token)
    .fetch_optional(db)
    .await?;
    Ok(user)
}

async fn find_bot_by_access_token(db: &PgPool, token: &str) -> AppResult<Option<AgentBot>> {
    let bot = sqlx::query_as::<_, AgentBot>(
        r#"
        SELECT ab.* FROM agent_bots ab
        INNER JOIN access_tokens t ON t.owner_id = ab.id
        WHERE t.owner_type = 'AgentBot' AND t.token = $1
        LIMIT 1
        "#,
    )
    .bind(token)
    .fetch_optional(db)
    .await?;
    Ok(bot)
}

pub async fn ensure_account_access(
    db: &PgPool,
    auth: &AuthUser,
    account_id: i32,
) -> AppResult<i32> {
    if let Some(ref bot) = auth.bot {
        if bot.account_id == Some(account_id) || bot.account_id.is_none() {
            return Ok(UserRole::Administrator as i32);
        }
        return Err(AppError::Unauthorized(
            "Bot is not authorized for this account".to_string(),
        ));
    }
    let au = ensure_account_member(db, auth.user.id, account_id).await?;
    Ok(au.role)
}

pub async fn ensure_account_member(
    db: &PgPool,
    user_id: i32,
    account_id: i32,
) -> AppResult<AccountUser> {
    let au = sqlx::query_as::<_, AccountUser>(
        "SELECT * FROM account_users WHERE account_id = $1 AND user_id = $2",
    )
    .bind(account_id)
    .bind(user_id)
    .fetch_optional(db)
    .await?
    .ok_or_else(|| AppError::Unauthorized("You are not authorized to access this account".to_string()))?;
    Ok(au)
}

pub async fn ensure_account_admin(
    db: &PgPool,
    user_id: i32,
    account_id: i32,
) -> AppResult<AccountUser> {
    let au = ensure_account_member(db, user_id, account_id).await?;
    if UserRole::from_i32(au.role) != UserRole::Administrator {
        return Err(AppError::Unauthorized(
            "Administrator role required".to_string(),
        ));
    }
    Ok(au)
}

#[derive(sqlx::FromRow)]
struct AccountMembershipRow {
    id: i32,
    name: String,
    status: i32,
    role: i32,
    availability: i32,
    auto_offline: bool,
    active_at: Option<chrono::DateTime<Utc>>,
}

pub async fn build_user_profile(db: &PgPool, user: &User) -> AppResult<UserProfile> {
    let rows = sqlx::query_as::<_, AccountMembershipRow>(
        r#"
        SELECT a.id, a.name, a.status, au.role, au.availability, au.auto_offline, au.active_at
        FROM account_users au
        INNER JOIN accounts a ON a.id = au.account_id
        WHERE au.user_id = $1
        ORDER BY au.id ASC
        "#,
    )
    .bind(user.id)
    .fetch_all(db)
    .await?;

    let accounts: Vec<AccountMembership> = rows
        .into_iter()
        .map(|r| {
            let role_enum = UserRole::from_i32(r.role);
            let avail_enum = Availability::from_i32(r.availability);
            let permissions = if role_enum == UserRole::Administrator {
                vec!["administrator".to_string()]
            } else {
                vec!["agent".to_string()]
            };
            AccountMembership {
                id: r.id,
                name: r.name,
                status: if r.status == 0 {
                    "active".to_string()
                } else {
                    "suspended".to_string()
                },
                role: role_enum.as_str().to_string(),
                permissions,
                availability: avail_enum.as_str().to_string(),
                availability_status: avail_enum.as_str().to_string(),
                auto_offline: r.auto_offline,
                active_at: r.active_at,
            }
        })
        .collect();

    let access_token: Option<String> = sqlx::query_scalar(
        "SELECT token FROM access_tokens WHERE owner_type = 'User' AND owner_id = $1 LIMIT 1",
    )
    .bind(user.id as i64)
    .fetch_optional(db)
    .await?;

    let primary_account = accounts.first();
    let availability_str = Availability::from_i32(user.availability).as_str().to_string();

    Ok(UserProfile {
        id: user.id,
        uid: user.uid.clone(),
        name: user.name.clone(),
        display_name: user.display_name.clone(),
        email: user.email.clone(),
        pubsub_token: user.pubsub_token.clone(),
        availability_status: availability_str,
        available_name: user
            .display_name
            .clone()
            .unwrap_or_else(|| user.name.clone()),
        role: primary_account.map(|a| a.role.clone()),
        account_id: primary_account.map(|a| a.id),
        access_token,
        ui_settings: user.ui_settings.clone(),
        custom_attributes: user.custom_attributes.clone(),
        message_signature: user.message_signature.clone(),
        confirmed: user.confirmed_at.is_some(),
        accounts,
    })
}

fn attach_devise_headers(
    headers: &mut HeaderMap,
    token: &str,
    client: &str,
    uid: &str,
    exp: usize,
) {
    if let Ok(v) = HeaderValue::from_str(token) {
        headers.insert("access-token", v);
    }
    if let Ok(v) = HeaderValue::from_str(client) {
        headers.insert("client", v);
    }
    if let Ok(v) = HeaderValue::from_str(uid) {
        headers.insert("uid", v);
    }
    if let Ok(v) = HeaderValue::from_str(&exp.to_string()) {
        headers.insert("expiry", v);
    }
    headers.insert("token-type", HeaderValue::from_static("Bearer"));
}

// ============================================================================
// Handlers
// ============================================================================

async fn auth_status(State(state): State<AppState>) -> AppResult<Json<Value>> {
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM users")
        .fetch_one(&state.db)
        .await?;
    Ok(Json(json!({
        "ok": true,
        "needSetup": count == 0
    })))
}

#[derive(Debug, Deserialize)]
struct SetupRequest {
    name: String,
    email: String,
    password: String,
    account_name: Option<String>,
}

async fn auth_setup(
    State(state): State<AppState>,
    Json(payload): Json<SetupRequest>,
) -> AppResult<Response> {
    let name = payload.name.trim();
    let email = payload.email.trim().to_lowercase();
    if name.is_empty() || email.is_empty() || !email.contains('@') {
        return Err(AppError::BadRequest("Valid name and email are required".to_string()));
    }
    if payload.password.len() < 6 {
        return Err(AppError::BadRequest(
            "Password must be at least 6 characters".to_string(),
        ));
    }

    let password_hash = hash_password(&payload.password)?;
    let account_name = payload
        .account_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Ferrum")
        .to_string();

    let mut tx = state.db.begin().await?;

    sqlx::query("LOCK TABLE users IN EXCLUSIVE MODE")
        .execute(&mut *tx)
        .await?;

    let existing_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM users")
        .fetch_one(&mut *tx)
        .await?;
    if existing_count > 0 {
        return Err(AppError::Conflict("Initial setup already completed".to_string()));
    }

    let account_id: i32 = sqlx::query_scalar(
        "INSERT INTO accounts (name, support_email) VALUES ($1, $2) RETURNING id",
    )
    .bind(&account_name)
    .bind(&email)
    .fetch_one(&mut *tx)
    .await?;

    let client_id = generate_random_hex(12);
    let user = sqlx::query_as::<_, User>(
        r#"
        INSERT INTO users (provider, uid, encrypted_password, name, display_name, email, confirmed_at)
        VALUES ('email', $1, $2, $3, $3, $1, NOW())
        RETURNING *
        "#,
    )
    .bind(&email)
    .bind(&password_hash)
    .bind(name)
    .fetch_one(&mut *tx)
    .await?;

    let (jwt, exp) = issue_jwt(&user, &state.config.jwt_secret, &client_id)?;
    let token_hash = sha256_hex(&jwt);
    let tokens_val = json!({
        client_id.clone(): {
            "token_hash": token_hash,
            "expiry": exp
        }
    });
    sqlx::query("UPDATE users SET tokens = $1, updated_at = NOW() WHERE id = $2")
        .bind(tokens_val)
        .bind(user.id)
        .execute(&mut *tx)
        .await?;

    sqlx::query(
        "INSERT INTO account_users (account_id, user_id, role, active_at) VALUES ($1, $2, 1, NOW())",
    )
    .bind(account_id)
    .bind(user.id)
    .execute(&mut *tx)
    .await?;

    sqlx::query("INSERT INTO access_tokens (owner_type, owner_id) VALUES ('User', $1)")
        .bind(user.id as i64)
        .execute(&mut *tx)
        .await?;

    tx.commit().await?;

    let profile = build_user_profile(&state.db, &user).await?;

    let mut headers = HeaderMap::new();
    attach_devise_headers(&mut headers, &jwt, &client_id, &user.uid, exp);

    Ok((
        StatusCode::CREATED,
        headers,
        Json(json!({
            "ok": true,
            "token": jwt,
            "user": profile
        })),
    )
        .into_response())
}

#[derive(Debug, Deserialize)]
struct SignInRequest {
    email: String,
    password: String,
}

async fn sign_in(
    State(state): State<AppState>,
    Json(payload): Json<SignInRequest>,
) -> AppResult<Response> {
    let email = payload.email.trim();
    let user = find_user_by_email_or_uid(&state.db, email)
        .await?
        .ok_or_else(|| AppError::Unauthorized("Invalid login credentials. Please try again.".to_string()))?;

    if !verify_password(&payload.password, &user.encrypted_password) {
        return Err(AppError::Unauthorized(
            "Invalid login credentials. Please try again.".to_string(),
        ));
    }

    let client_id = generate_random_hex(12);
    let (jwt, exp) = issue_jwt(&user, &state.config.jwt_secret, &client_id)?;
    let token_hash = sha256_hex(&jwt);

    let mut tokens_obj = user.tokens.as_object().cloned().unwrap_or_default();
    tokens_obj.insert(
        client_id.clone(),
        json!({
            "token_hash": token_hash,
            "expiry": exp
        }),
    );

    sqlx::query("UPDATE users SET tokens = $1, updated_at = NOW() WHERE id = $2")
        .bind(Value::Object(tokens_obj))
        .bind(user.id)
        .execute(&state.db)
        .await?;

    let profile = build_user_profile(&state.db, &user).await?;

    let mut headers = HeaderMap::new();
    attach_devise_headers(&mut headers, &jwt, &client_id, &user.uid, exp);

    Ok((
        StatusCode::OK,
        headers,
        Json(json!({
            "data": profile,
            "token": jwt
        })),
    )
        .into_response())
}

async fn sign_out(
    State(state): State<AppState>,
    auth: AuthUser,
    headers: HeaderMap,
) -> AppResult<Json<Value>> {
    let mut client_id = headers
        .get("client")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    if client_id.is_none() {
        let bearer_or_access = headers
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.strip_prefix("Bearer ").or_else(|| v.strip_prefix("bearer ")))
            .or_else(|| headers.get("access-token").and_then(|v| v.to_str().ok()))
            .map(str::trim);

        if let Some(token) = bearer_or_access {
            if let Ok(token_data) = decode::<Claims>(
                token,
                &DecodingKey::from_secret(state.config.jwt_secret.as_bytes()),
                &Validation::default(),
            ) {
                if !token_data.claims.jti.is_empty() {
                    client_id = Some(token_data.claims.jti);
                }
            }
        }
    }

    if let Some(cid) = client_id {
        let mut tokens_obj = auth.user.tokens.as_object().cloned().unwrap_or_default();
        tokens_obj.remove(&cid);
        sqlx::query("UPDATE users SET tokens = $1, updated_at = NOW() WHERE id = $2")
            .bind(Value::Object(tokens_obj))
            .bind(auth.user.id)
            .execute(&state.db)
            .await?;
    }

    Ok(Json(json!({ "success": true })))
}

async fn get_profile(State(state): State<AppState>, auth: AuthUser) -> AppResult<Json<UserProfile>> {
    let profile = build_user_profile(&state.db, &auth.user).await?;
    Ok(Json(profile))
}

#[derive(Debug, Deserialize)]
struct UpdateProfileRequest {
    profile: Option<ProfileFields>,
    name: Option<String>,
    display_name: Option<String>,
    email: Option<String>,
    message_signature: Option<String>,
    ui_settings: Option<Value>,
    custom_attributes: Option<Value>,
    password: Option<String>,
    current_password: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ProfileFields {
    name: Option<String>,
    display_name: Option<String>,
    email: Option<String>,
    message_signature: Option<String>,
    ui_settings: Option<Value>,
    custom_attributes: Option<Value>,
    password: Option<String>,
    current_password: Option<String>,
}

async fn update_profile(
    State(state): State<AppState>,
    auth: AuthUser,
    Json(payload): Json<UpdateProfileRequest>,
) -> AppResult<Json<UserProfile>> {
    let nested = payload.profile.as_ref();
    let name = nested
        .and_then(|p| p.name.clone())
        .or(payload.name)
        .unwrap_or_else(|| auth.user.name.clone());
    let display_name = nested
        .and_then(|p| p.display_name.clone())
        .or(payload.display_name)
        .or_else(|| auth.user.display_name.clone());
    let email = nested
        .and_then(|p| p.email.clone())
        .or(payload.email)
        .map(|e| e.trim().to_lowercase())
        .unwrap_or_else(|| auth.user.email.clone());
    if email.is_empty() || !email.contains('@') {
        return Err(AppError::UnprocessableEntity(
            "Valid email is required".to_string(),
        ));
    }
    if !email.eq_ignore_ascii_case(&auth.user.email) {
        let email_taken: Option<i32> = sqlx::query_scalar(
            "SELECT id FROM users WHERE (LOWER(email) = LOWER($1) OR LOWER(uid) = LOWER($1)) AND id != $2 LIMIT 1",
        )
        .bind(&email)
        .bind(auth.user.id)
        .fetch_optional(&state.db)
        .await?;
        if email_taken.is_some() {
            return Err(AppError::UnprocessableEntity(
                "Email has already been taken".to_string(),
            ));
        }
    }
    let message_signature = nested
        .and_then(|p| p.message_signature.clone())
        .or(payload.message_signature)
        .or_else(|| auth.user.message_signature.clone());
    let ui_settings = nested
        .and_then(|p| p.ui_settings.clone())
        .or(payload.ui_settings)
        .unwrap_or_else(|| auth.user.ui_settings.clone());
    let custom_attributes = nested
        .and_then(|p| p.custom_attributes.clone())
        .or(payload.custom_attributes)
        .unwrap_or_else(|| auth.user.custom_attributes.clone());

    let new_password = nested.and_then(|p| p.password.clone()).or(payload.password);
    let current_password = nested
        .and_then(|p| p.current_password.clone())
        .or(payload.current_password);

    let encrypted_password = if let Some(pw) = new_password {
        let cur = current_password.ok_or_else(|| {
            AppError::UnprocessableEntity("Current password is required".to_string())
        })?;
        if !verify_password(&cur, &auth.user.encrypted_password) {
            return Err(AppError::UnprocessableEntity(
                "Current password is invalid".to_string(),
            ));
        }
        if pw.len() < 6 {
            return Err(AppError::UnprocessableEntity(
                "Password must be at least 6 characters".to_string(),
            ));
        }
        hash_password(&pw)?
    } else {
        auth.user.encrypted_password.clone()
    };

    let updated = sqlx::query_as::<_, User>(
        r#"
        UPDATE users
        SET name = $1,
            display_name = $2,
            email = $3,
            uid = $3,
            message_signature = $4,
            ui_settings = $5,
            custom_attributes = $6,
            encrypted_password = $7,
            updated_at = NOW()
        WHERE id = $8
        RETURNING *
        "#,
    )
    .bind(name.trim())
    .bind(display_name)
    .bind(&email)
    .bind(message_signature)
    .bind(ui_settings)
    .bind(custom_attributes)
    .bind(encrypted_password)
    .bind(auth.user.id)
    .fetch_one(&state.db)
    .await
    .map_err(|e| {
        if let sqlx::Error::Database(db_err) = &e {
            if db_err.code().as_deref() == Some("23505") {
                return AppError::UnprocessableEntity(
                    "Email has already been taken".to_string(),
                );
            }
        }
        AppError::Database(e)
    })?;

    let profile = build_user_profile(&state.db, &updated).await?;
    Ok(Json(profile))
}

#[derive(Debug, Deserialize)]
struct AvailabilityRequest {
    profile: Option<AvailabilityNested>,
    availability: Option<Value>,
    account_id: Option<i32>,
}

#[derive(Debug, Deserialize)]
struct AvailabilityNested {
    availability: Option<Value>,
    account_id: Option<i32>,
}

fn parse_availability(val: &Value) -> AppResult<Availability> {
    if let Some(s) = val.as_str() {
        Availability::from_str_opt(s)
            .ok_or_else(|| AppError::UnprocessableEntity(format!("Invalid availability: {}", s)))
    } else if let Some(i) = val.as_i64() {
        match i {
            0 => Ok(Availability::Online),
            1 => Ok(Availability::Offline),
            2 => Ok(Availability::Busy),
            _ => Err(AppError::UnprocessableEntity("Invalid availability value".to_string())),
        }
    } else {
        Err(AppError::UnprocessableEntity("availability is required".to_string()))
    }
}

async fn update_availability(
    State(state): State<AppState>,
    auth: AuthUser,
    Json(payload): Json<AvailabilityRequest>,
) -> AppResult<Json<UserProfile>> {
    let avail_val = payload
        .profile
        .as_ref()
        .and_then(|p| p.availability.clone())
        .or(payload.availability)
        .ok_or_else(|| AppError::UnprocessableEntity("availability is required".to_string()))?;
    let avail = parse_availability(&avail_val)?;
    let avail_i32 = avail as i32;

    let account_id = payload
        .profile
        .as_ref()
        .and_then(|p| p.account_id)
        .or(payload.account_id);

    let updated = sqlx::query_as::<_, User>(
        "UPDATE users SET availability = $1, updated_at = NOW() WHERE id = $2 RETURNING *",
    )
    .bind(avail_i32)
    .bind(auth.user.id)
    .fetch_one(&state.db)
    .await?;

    if let Some(acc_id) = account_id {
        sqlx::query(
            "UPDATE account_users SET availability = $1, active_at = NOW(), updated_at = NOW() WHERE user_id = $2 AND account_id = $3",
        )
        .bind(avail_i32)
        .bind(auth.user.id)
        .bind(acc_id)
        .execute(&state.db)
        .await?;
    } else {
        sqlx::query(
            "UPDATE account_users SET availability = $1, active_at = NOW(), updated_at = NOW() WHERE user_id = $2",
        )
        .bind(avail_i32)
        .bind(auth.user.id)
        .execute(&state.db)
        .await?;
    }

    let profile = build_user_profile(&state.db, &updated).await?;
    Ok(Json(profile))
}

async fn reset_access_token(
    State(state): State<AppState>,
    auth: AuthUser,
) -> AppResult<Json<UserProfile>> {
    let new_token = generate_random_hex(24);
    let rows_affected = sqlx::query(
        "UPDATE access_tokens SET token = $1, updated_at = NOW() WHERE owner_type = 'User' AND owner_id = $2",
    )
    .bind(&new_token)
    .bind(auth.user.id as i64)
    .execute(&state.db)
    .await?
    .rows_affected();

    if rows_affected == 0 {
        sqlx::query(
            "INSERT INTO access_tokens (owner_type, owner_id, token) VALUES ('User', $1, $2)",
        )
        .bind(auth.user.id as i64)
        .bind(&new_token)
        .execute(&state.db)
        .await?;
    }

    let profile = build_user_profile(&state.db, &auth.user).await?;
    Ok(Json(profile))
}

#[derive(Debug, Deserialize)]
struct SetActiveAccountRequest {
    account_id: i32,
}

async fn set_active_account(
    State(state): State<AppState>,
    auth: AuthUser,
    Json(payload): Json<SetActiveAccountRequest>,
) -> AppResult<Json<Value>> {
    ensure_account_member(&state.db, auth.user.id, payload.account_id).await?;
    sqlx::query(
        "UPDATE account_users SET active_at = NOW(), updated_at = NOW() WHERE user_id = $1 AND account_id = $2",
    )
    .bind(auth.user.id)
    .bind(payload.account_id)
    .execute(&state.db)
    .await?;
    Ok(Json(json!({ "ok": true })))
}
