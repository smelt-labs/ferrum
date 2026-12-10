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
        inbox::{
            reply_time_str, sender_name_type_str, validate_timezone, ChannelApi,
            ChannelWebWidget, Inbox, InboxView, WorkingHour,
        },
        user::{AgentView, Availability, UserRole},
    },
};
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::PgPool;

pub fn router() -> Router<AppState> {
    Router::new()
        .route(
            "/api/v1/accounts/{account_id}/inboxes",
            get(list_inboxes).post(create_inbox),
        )
        .route(
            "/api/v1/accounts/{account_id}/inboxes/{id}",
            get(get_inbox).patch(update_inbox).delete(delete_inbox),
        )
        .route(
            "/api/v1/accounts/{account_id}/inbox_members",
            axum::routing::post(add_inbox_members)
                .patch(update_inbox_members)
                .delete(delete_inbox_members),
        )
        .route(
            "/api/v1/accounts/{account_id}/inbox_members/{inbox_id}",
            get(get_inbox_members),
        )
}

#[derive(sqlx::FromRow)]
struct InboxMemberRow {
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

impl From<InboxMemberRow> for AgentView {
    fn from(r: InboxMemberRow) -> Self {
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

async fn build_inbox_view(db: &PgPool, inbox: Inbox) -> AppResult<InboxView> {
    let working_hours = sqlx::query_as::<_, WorkingHour>(
        "SELECT * FROM working_hours WHERE inbox_id = $1 ORDER BY day_of_week ASC",
    )
    .bind(inbox.id)
    .fetch_all(db)
    .await?;

    let (
        website_url,
        website_token,
        widget_color,
        welcome_title,
        welcome_tagline,
        hmac_token,
        hmac_mandatory,
        pre_chat_form_enabled,
        pre_chat_form_options,
        continuity_via_email,
        allowed_domains,
        reply_time,
        webhook_url,
        inbox_identifier,
    ) = if inbox.channel_type == "Channel::WebWidget" {
        let cw = sqlx::query_as::<_, ChannelWebWidget>(
            "SELECT * FROM channel_web_widgets WHERE id = $1",
        )
        .bind(inbox.channel_id)
        .fetch_optional(db)
        .await?;
        if let Some(cw) = cw {
            (
                cw.website_url,
                Some(cw.website_token),
                Some(cw.widget_color),
                cw.welcome_title,
                cw.welcome_tagline,
                Some(cw.hmac_token),
                Some(cw.hmac_mandatory),
                Some(cw.pre_chat_form_enabled),
                Some(cw.pre_chat_form_options),
                Some(cw.continuity_via_email),
                Some(cw.allowed_domains),
                Some(reply_time_str(cw.reply_time).to_string()),
                None,
                None,
            )
        } else {
            (
                None, None, None, None, None, None, None, None, None, None, None, None, None, None,
            )
        }
    } else if inbox.channel_type == "Channel::Api" {
        let ca = sqlx::query_as::<_, ChannelApi>("SELECT * FROM channel_api WHERE id = $1")
            .bind(inbox.channel_id)
            .fetch_optional(db)
            .await?;
        if let Some(ca) = ca {
            (
                None,
                None,
                None,
                None,
                None,
                Some(ca.hmac_token),
                Some(ca.hmac_mandatory),
                None,
                None,
                None,
                None,
                None,
                ca.webhook_url,
                Some(ca.identifier),
            )
        } else {
            (
                None, None, None, None, None, None, None, None, None, None, None, None, None, None,
            )
        }
    } else {
        (
            None, None, None, None, None, None, None, None, None, None, None, None, None, None,
        )
    };

    Ok(InboxView {
        id: inbox.id,
        account_id: inbox.account_id,
        channel_id: inbox.channel_id,
        channel_type: inbox.channel_type,
        name: inbox.name,
        enable_auto_assignment: inbox.enable_auto_assignment,
        greeting_enabled: inbox.greeting_enabled,
        greeting_message: inbox.greeting_message,
        working_hours_enabled: inbox.working_hours_enabled,
        out_of_office_message: inbox.out_of_office_message,
        timezone: inbox.timezone,
        enable_email_collect: inbox.enable_email_collect,
        csat_survey_enabled: inbox.csat_survey_enabled,
        allow_messages_after_resolved: inbox.allow_messages_after_resolved,
        lock_to_single_conversation: inbox.lock_to_single_conversation,
        sender_name_type: sender_name_type_str(inbox.sender_name_type).to_string(),
        business_name: inbox.business_name,
        portal_id: inbox.portal_id,
        website_url,
        website_token,
        widget_color,
        welcome_title,
        welcome_tagline,
        hmac_token,
        hmac_mandatory,
        pre_chat_form_enabled,
        pre_chat_form_options,
        continuity_via_email,
        allowed_domains,
        reply_time,
        webhook_url,
        inbox_identifier,
        working_hours,
        created_at: inbox.created_at,
        updated_at: inbox.updated_at,
    })
}

async fn list_inboxes(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(account_id): Path<i32>,
) -> AppResult<Json<Value>> {
    let au = ensure_account_member(&state.db, auth.user.id, account_id).await?;

    let inboxes = if UserRole::from_i32(au.role) == UserRole::Administrator {
        sqlx::query_as::<_, Inbox>(
            "SELECT * FROM inboxes WHERE account_id = $1 ORDER BY id ASC",
        )
        .bind(account_id)
        .fetch_all(&state.db)
        .await?
    } else {
        sqlx::query_as::<_, Inbox>(
            r#"
            SELECT i.* FROM inboxes i
            INNER JOIN inbox_members im ON im.inbox_id = i.id
            WHERE i.account_id = $1 AND im.user_id = $2
            ORDER BY i.id ASC
            "#,
        )
        .bind(account_id)
        .bind(auth.user.id)
        .fetch_all(&state.db)
        .await?
    };

    let mut views = Vec::with_capacity(inboxes.len());
    for inbox in inboxes {
        views.push(build_inbox_view(&state.db, inbox).await?);
    }

    Ok(Json(json!({ "payload": views })))
}

#[derive(Debug, Deserialize)]
struct CreateChannelPayload {
    #[serde(rename = "type")]
    channel_type: String,
    website_url: Option<String>,
    widget_color: Option<String>,
    welcome_title: Option<String>,
    welcome_tagline: Option<String>,
    hmac_mandatory: Option<bool>,
    pre_chat_form_enabled: Option<bool>,
    pre_chat_form_options: Option<Value>,
    continuity_via_email: Option<bool>,
    allowed_domains: Option<String>,
    webhook_url: Option<String>,
}

#[derive(Debug, Deserialize)]
struct CreateInboxRequest {
    name: String,
    enable_auto_assignment: Option<bool>,
    greeting_enabled: Option<bool>,
    greeting_message: Option<String>,
    working_hours_enabled: Option<bool>,
    out_of_office_message: Option<String>,
    timezone: Option<String>,
    enable_email_collect: Option<bool>,
    csat_survey_enabled: Option<bool>,
    allow_messages_after_resolved: Option<bool>,
    lock_to_single_conversation: Option<bool>,
    business_name: Option<String>,
    channel: CreateChannelPayload,
}

async fn create_inbox(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(account_id): Path<i32>,
    Json(payload): Json<CreateInboxRequest>,
) -> AppResult<Json<InboxView>> {
    ensure_account_admin(&state.db, auth.user.id, account_id).await?;

    let name = payload.name.trim();
    if name.is_empty() {
        return Err(AppError::UnprocessableEntity(
            "Inbox name cannot be empty".to_string(),
        ));
    }

    let timezone = payload.timezone.as_deref().unwrap_or("UTC").trim();
    if let Err(msg) = validate_timezone(timezone) {
        return Err(AppError::UnprocessableEntity(msg));
    }

    let ch_type_norm = payload.channel.channel_type.trim().to_lowercase();
    if ch_type_norm != "web_widget" && ch_type_norm != "api" {
        return Err(AppError::UnprocessableEntity(format!(
            "Unsupported channel type: {}",
            payload.channel.channel_type
        )));
    }

    let mut tx = state.db.begin().await?;

    let (channel_id, channel_type_db) = if ch_type_norm == "web_widget" {
        let cw = sqlx::query_as::<_, ChannelWebWidget>(
            r#"
            INSERT INTO channel_web_widgets (
                account_id, website_url, widget_color, welcome_title, welcome_tagline,
                pre_chat_form_enabled, pre_chat_form_options, hmac_mandatory,
                continuity_via_email, allowed_domains
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)
            RETURNING *
            "#,
        )
        .bind(account_id)
        .bind(payload.channel.website_url.as_deref())
        .bind(
            payload
                .channel
                .widget_color
                .as_deref()
                .unwrap_or("#1f93ff"),
        )
        .bind(payload.channel.welcome_title.as_deref())
        .bind(payload.channel.welcome_tagline.as_deref())
        .bind(payload.channel.pre_chat_form_enabled.unwrap_or(false))
        .bind(
            payload
                .channel
                .pre_chat_form_options
                .clone()
                .unwrap_or_else(|| json!({})),
        )
        .bind(payload.channel.hmac_mandatory.unwrap_or(false))
        .bind(payload.channel.continuity_via_email.unwrap_or(true))
        .bind(payload.channel.allowed_domains.as_deref().unwrap_or(""))
        .fetch_one(&mut *tx)
        .await?;
        (cw.id, "Channel::WebWidget")
    } else {
        let ca = sqlx::query_as::<_, ChannelApi>(
            r#"
            INSERT INTO channel_api (account_id, webhook_url, hmac_mandatory)
            VALUES ($1, $2, $3)
            RETURNING *
            "#,
        )
        .bind(account_id)
        .bind(payload.channel.webhook_url.as_deref())
        .bind(payload.channel.hmac_mandatory.unwrap_or(false))
        .fetch_one(&mut *tx)
        .await?;
        (ca.id, "Channel::Api")
    };

    let inbox = sqlx::query_as::<_, Inbox>(
        r#"
        INSERT INTO inboxes (
            channel_id, channel_type, account_id, name, enable_auto_assignment,
            greeting_enabled, greeting_message, working_hours_enabled, out_of_office_message,
            timezone, enable_email_collect, csat_survey_enabled, allow_messages_after_resolved,
            lock_to_single_conversation, business_name
        )
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15)
        RETURNING *
        "#,
    )
    .bind(channel_id)
    .bind(channel_type_db)
    .bind(account_id)
    .bind(name)
    .bind(payload.enable_auto_assignment.unwrap_or(true))
    .bind(payload.greeting_enabled.unwrap_or(false))
    .bind(payload.greeting_message.as_deref())
    .bind(payload.working_hours_enabled.unwrap_or(false))
    .bind(payload.out_of_office_message.as_deref())
    .bind(timezone)
    .bind(payload.enable_email_collect.unwrap_or(true))
    .bind(payload.csat_survey_enabled.unwrap_or(false))
    .bind(payload.allow_messages_after_resolved.unwrap_or(true))
    .bind(payload.lock_to_single_conversation.unwrap_or(false))
    .bind(payload.business_name.as_deref())
    .fetch_one(&mut *tx)
    .await?;

    for day in 0..=6 {
        sqlx::query(
            r#"
            INSERT INTO working_hours (inbox_id, account_id, day_of_week, closed_all_day, open_all_day, open_hour, open_minutes, close_hour, close_minutes)
            VALUES ($1, $2, $3, FALSE, FALSE, 9, 0, 17, 0)
            "#,
        )
        .bind(inbox.id)
        .bind(account_id)
        .bind(day)
        .execute(&mut *tx)
        .await?;
    }

    tx.commit().await?;

    let view = build_inbox_view(&state.db, inbox).await?;
    Ok(Json(view))
}

async fn get_inbox(
    State(state): State<AppState>,
    auth: AuthUser,
    Path((account_id, id)): Path<(i32, i32)>,
) -> AppResult<Json<InboxView>> {
    let au = ensure_account_member(&state.db, auth.user.id, account_id).await?;

    let inbox = sqlx::query_as::<_, Inbox>(
        "SELECT * FROM inboxes WHERE id = $1 AND account_id = $2",
    )
    .bind(id)
    .bind(account_id)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| AppError::NotFound("Inbox not found".to_string()))?;

    if UserRole::from_i32(au.role) != UserRole::Administrator {
        let is_member: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM inbox_members WHERE inbox_id = $1 AND user_id = $2)",
        )
        .bind(inbox.id)
        .bind(auth.user.id)
        .fetch_one(&state.db)
        .await?;
        if !is_member {
            return Err(AppError::Forbidden(
                "You do not have access to this inbox".to_string(),
            ));
        }
    }

    let view = build_inbox_view(&state.db, inbox).await?;
    Ok(Json(view))
}

#[derive(Debug, Deserialize)]
struct UpdateWorkingHour {
    day_of_week: i32,
    closed_all_day: Option<bool>,
    open_all_day: Option<bool>,
    open_hour: Option<i32>,
    open_minutes: Option<i32>,
    close_hour: Option<i32>,
    close_minutes: Option<i32>,
}

#[derive(Debug, Deserialize)]
struct UpdateChannelPayload {
    website_url: Option<String>,
    widget_color: Option<String>,
    welcome_title: Option<String>,
    welcome_tagline: Option<String>,
    hmac_mandatory: Option<bool>,
    pre_chat_form_enabled: Option<bool>,
    pre_chat_form_options: Option<Value>,
    continuity_via_email: Option<bool>,
    allowed_domains: Option<String>,
    webhook_url: Option<String>,
}

#[derive(Debug, Deserialize)]
struct UpdateInboxRequest {
    name: Option<String>,
    enable_auto_assignment: Option<bool>,
    greeting_enabled: Option<bool>,
    greeting_message: Option<String>,
    working_hours_enabled: Option<bool>,
    out_of_office_message: Option<String>,
    timezone: Option<String>,
    enable_email_collect: Option<bool>,
    csat_survey_enabled: Option<bool>,
    allow_messages_after_resolved: Option<bool>,
    lock_to_single_conversation: Option<bool>,
    business_name: Option<String>,
    channel: Option<UpdateChannelPayload>,
    working_hours: Option<Vec<UpdateWorkingHour>>,
}

async fn update_inbox(
    State(state): State<AppState>,
    auth: AuthUser,
    Path((account_id, id)): Path<(i32, i32)>,
    Json(payload): Json<UpdateInboxRequest>,
) -> AppResult<Json<InboxView>> {
    ensure_account_admin(&state.db, auth.user.id, account_id).await?;

    let existing = sqlx::query_as::<_, Inbox>(
        "SELECT * FROM inboxes WHERE id = $1 AND account_id = $2",
    )
    .bind(id)
    .bind(account_id)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| AppError::NotFound("Inbox not found".to_string()))?;

    let new_name = match payload.name.as_deref() {
        Some(n) => {
            let trimmed = n.trim();
            if trimmed.is_empty() {
                return Err(AppError::UnprocessableEntity(
                    "Inbox name cannot be empty".to_string(),
                ));
            }
            trimmed.to_string()
        }
        None => existing.name.clone(),
    };

    let new_timezone = match payload.timezone.as_deref() {
        Some(tz) => {
            let trimmed = tz.trim();
            if let Err(msg) = validate_timezone(trimmed) {
                return Err(AppError::UnprocessableEntity(msg));
            }
            trimmed.to_string()
        }
        None => existing.timezone.clone(),
    };

    let mut tx = state.db.begin().await?;

    let updated = sqlx::query_as::<_, Inbox>(
        r#"
        UPDATE inboxes
        SET name = $1,
            enable_auto_assignment = $2,
            greeting_enabled = $3,
            greeting_message = $4,
            working_hours_enabled = $5,
            out_of_office_message = $6,
            timezone = $7,
            enable_email_collect = $8,
            csat_survey_enabled = $9,
            allow_messages_after_resolved = $10,
            lock_to_single_conversation = $11,
            business_name = $12,
            updated_at = NOW()
        WHERE id = $13 AND account_id = $14
        RETURNING *
        "#,
    )
    .bind(new_name)
    .bind(payload.enable_auto_assignment.unwrap_or(existing.enable_auto_assignment))
    .bind(payload.greeting_enabled.unwrap_or(existing.greeting_enabled))
    .bind(payload.greeting_message.or(existing.greeting_message))
    .bind(payload.working_hours_enabled.unwrap_or(existing.working_hours_enabled))
    .bind(payload.out_of_office_message.or(existing.out_of_office_message))
    .bind(new_timezone)
    .bind(payload.enable_email_collect.unwrap_or(existing.enable_email_collect))
    .bind(payload.csat_survey_enabled.unwrap_or(existing.csat_survey_enabled))
    .bind(
        payload
            .allow_messages_after_resolved
            .unwrap_or(existing.allow_messages_after_resolved),
    )
    .bind(
        payload
            .lock_to_single_conversation
            .unwrap_or(existing.lock_to_single_conversation),
    )
    .bind(payload.business_name.or(existing.business_name))
    .bind(id)
    .bind(account_id)
    .fetch_one(&mut *tx)
    .await?;

    if let Some(ch) = payload.channel {
        if existing.channel_type == "Channel::WebWidget" {
            if let Some(cw) = sqlx::query_as::<_, ChannelWebWidget>(
                "SELECT * FROM channel_web_widgets WHERE id = $1",
            )
            .bind(existing.channel_id)
            .fetch_optional(&mut *tx)
            .await?
            {
                sqlx::query(
                    r#"
                    UPDATE channel_web_widgets
                    SET website_url = $1,
                        widget_color = $2,
                        welcome_title = $3,
                        welcome_tagline = $4,
                        hmac_mandatory = $5,
                        pre_chat_form_enabled = $6,
                        pre_chat_form_options = $7,
                        continuity_via_email = $8,
                        allowed_domains = $9,
                        updated_at = NOW()
                    WHERE id = $10
                    "#,
                )
                .bind(ch.website_url.or(cw.website_url))
                .bind(ch.widget_color.unwrap_or(cw.widget_color))
                .bind(ch.welcome_title.or(cw.welcome_title))
                .bind(ch.welcome_tagline.or(cw.welcome_tagline))
                .bind(ch.hmac_mandatory.unwrap_or(cw.hmac_mandatory))
                .bind(ch.pre_chat_form_enabled.unwrap_or(cw.pre_chat_form_enabled))
                .bind(ch.pre_chat_form_options.unwrap_or(cw.pre_chat_form_options))
                .bind(ch.continuity_via_email.unwrap_or(cw.continuity_via_email))
                .bind(ch.allowed_domains.unwrap_or(cw.allowed_domains))
                .bind(cw.id)
                .execute(&mut *tx)
                .await?;
            }
        } else if existing.channel_type == "Channel::Api" {
            if let Some(ca) =
                sqlx::query_as::<_, ChannelApi>("SELECT * FROM channel_api WHERE id = $1")
                    .bind(existing.channel_id)
                    .fetch_optional(&mut *tx)
                    .await?
            {
                sqlx::query(
                    r#"
                    UPDATE channel_api
                    SET webhook_url = $1, hmac_mandatory = $2, updated_at = NOW()
                    WHERE id = $3
                    "#,
                )
                .bind(ch.webhook_url.or(ca.webhook_url))
                .bind(ch.hmac_mandatory.unwrap_or(ca.hmac_mandatory))
                .bind(ca.id)
                .execute(&mut *tx)
                .await?;
            }
        }
    }

    if let Some(whs) = payload.working_hours {
        for wh in whs {
            sqlx::query(
                r#"
                UPDATE working_hours
                SET closed_all_day = COALESCE($1, closed_all_day),
                    open_all_day = COALESCE($2, open_all_day),
                    open_hour = COALESCE($3, open_hour),
                    open_minutes = COALESCE($4, open_minutes),
                    close_hour = COALESCE($5, close_hour),
                    close_minutes = COALESCE($6, close_minutes),
                    updated_at = NOW()
                WHERE inbox_id = $7 AND day_of_week = $8
                "#,
            )
            .bind(wh.closed_all_day)
            .bind(wh.open_all_day)
            .bind(wh.open_hour)
            .bind(wh.open_minutes)
            .bind(wh.close_hour)
            .bind(wh.close_minutes)
            .bind(id)
            .bind(wh.day_of_week)
            .execute(&mut *tx)
            .await?;
        }
    }

    tx.commit().await?;

    let view = build_inbox_view(&state.db, updated).await?;
    Ok(Json(view))
}

async fn delete_inbox(
    State(state): State<AppState>,
    auth: AuthUser,
    Path((account_id, id)): Path<(i32, i32)>,
) -> AppResult<Json<Value>> {
    ensure_account_admin(&state.db, auth.user.id, account_id).await?;

    let mut tx = state.db.begin().await?;
    let inbox = sqlx::query_as::<_, Inbox>(
        "SELECT * FROM inboxes WHERE id = $1 AND account_id = $2",
    )
    .bind(id)
    .bind(account_id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| AppError::NotFound("Inbox not found".to_string()))?;

    sqlx::query("DELETE FROM inboxes WHERE id = $1 AND account_id = $2")
        .bind(id)
        .bind(account_id)
        .execute(&mut *tx)
        .await?;

    if inbox.channel_type == "Channel::WebWidget" {
        sqlx::query("DELETE FROM channel_web_widgets WHERE id = $1")
            .bind(inbox.channel_id)
            .execute(&mut *tx)
            .await?;
    } else if inbox.channel_type == "Channel::Api" {
        sqlx::query("DELETE FROM channel_api WHERE id = $1")
            .bind(inbox.channel_id)
            .execute(&mut *tx)
            .await?;
    }

    tx.commit().await?;

    Ok(Json(json!({ "ok": true })))
}

async fn ensure_inbox_in_account(db: &PgPool, account_id: i32, inbox_id: i32) -> AppResult<()> {
    let exists: Option<i32> =
        sqlx::query_scalar("SELECT id FROM inboxes WHERE id = $1 AND account_id = $2")
            .bind(inbox_id)
            .bind(account_id)
            .fetch_optional(db)
            .await?;
    if exists.is_none() {
        return Err(AppError::NotFound("Inbox not found".to_string()));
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

async fn fetch_inbox_member_views(
    db: &PgPool,
    account_id: i32,
    inbox_id: i32,
) -> AppResult<Vec<AgentView>> {
    let rows = sqlx::query_as::<_, InboxMemberRow>(
        r#"
        SELECT u.id, au.account_id, au.availability, au.auto_offline, u.confirmed_at,
               u.email, u.display_name, u.name, au.role
        FROM inbox_members im
        INNER JOIN account_users au ON au.user_id = im.user_id AND au.account_id = $1
        INNER JOIN users u ON u.id = im.user_id
        WHERE im.inbox_id = $2
        ORDER BY u.id ASC
        "#,
    )
    .bind(account_id)
    .bind(inbox_id)
    .fetch_all(db)
    .await?;

    Ok(rows.into_iter().map(AgentView::from).collect())
}

#[derive(Debug, Deserialize)]
struct InboxMembersRequest {
    inbox_id: i32,
    user_ids: Vec<i32>,
}

async fn get_inbox_members(
    State(state): State<AppState>,
    auth: AuthUser,
    Path((account_id, inbox_id)): Path<(i32, i32)>,
) -> AppResult<Json<Value>> {
    ensure_account_member(&state.db, auth.user.id, account_id).await?;
    ensure_inbox_in_account(&state.db, account_id, inbox_id).await?;
    let members = fetch_inbox_member_views(&state.db, account_id, inbox_id).await?;
    Ok(Json(json!({ "payload": members })))
}

async fn add_inbox_members(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(account_id): Path<i32>,
    Json(payload): Json<InboxMembersRequest>,
) -> AppResult<Json<Value>> {
    ensure_account_admin(&state.db, auth.user.id, account_id).await?;
    ensure_inbox_in_account(&state.db, account_id, payload.inbox_id).await?;
    validate_account_users(&state.db, account_id, &payload.user_ids).await?;

    let mut tx = state.db.begin().await?;
    for uid in &payload.user_ids {
        sqlx::query(
            "INSERT INTO inbox_members (inbox_id, user_id) VALUES ($1, $2) ON CONFLICT (inbox_id, user_id) DO NOTHING",
        )
        .bind(payload.inbox_id)
        .bind(uid)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;

    let members = fetch_inbox_member_views(&state.db, account_id, payload.inbox_id).await?;
    Ok(Json(json!({ "payload": members })))
}

async fn update_inbox_members(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(account_id): Path<i32>,
    Json(payload): Json<InboxMembersRequest>,
) -> AppResult<Json<Value>> {
    ensure_account_admin(&state.db, auth.user.id, account_id).await?;
    ensure_inbox_in_account(&state.db, account_id, payload.inbox_id).await?;
    validate_account_users(&state.db, account_id, &payload.user_ids).await?;

    let mut tx = state.db.begin().await?;
    sqlx::query("DELETE FROM inbox_members WHERE inbox_id = $1")
        .bind(payload.inbox_id)
        .execute(&mut *tx)
        .await?;
    for uid in &payload.user_ids {
        sqlx::query(
            "INSERT INTO inbox_members (inbox_id, user_id) VALUES ($1, $2) ON CONFLICT (inbox_id, user_id) DO NOTHING",
        )
        .bind(payload.inbox_id)
        .bind(uid)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;

    let members = fetch_inbox_member_views(&state.db, account_id, payload.inbox_id).await?;
    Ok(Json(json!({ "payload": members })))
}

async fn delete_inbox_members(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(account_id): Path<i32>,
    Json(payload): Json<InboxMembersRequest>,
) -> AppResult<Json<Value>> {
    ensure_account_admin(&state.db, auth.user.id, account_id).await?;
    ensure_inbox_in_account(&state.db, account_id, payload.inbox_id).await?;

    sqlx::query("DELETE FROM inbox_members WHERE inbox_id = $1 AND user_id = ANY($2)")
        .bind(payload.inbox_id)
        .bind(&payload.user_ids)
        .execute(&state.db)
        .await?;

    Ok(Json(json!({ "ok": true })))
}
