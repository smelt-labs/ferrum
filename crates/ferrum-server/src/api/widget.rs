use crate::api::messages::{build_message_view, create_message_internal, CreateMessageParams};
use crate::api::public_inbox::verify_hmac_sha256;
use crate::services::{automation, webhooks};
use crate::state::AppState;
use axum::{
    extract::{FromRequestParts, State},
    http::request::Parts,
    routing::{get, patch, post},
    Json, Router,
};
use chrono::{Duration, Utc};
use ferrum_core::{
    error::{AppError, AppResult},
    models::{
        contact::{Contact, ContactInbox},
        conversation::{Conversation, ConversationStatus},
        inbox::{reply_time_str, ChannelWebWidget, Inbox},
        message::{ContentType, Message, MessageType, MessageView},
    },
    ws::WsEvent,
};
use jsonwebtoken::{decode, encode, DecodingKey, EncodingKey, Header, Validation};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/v1/widget/config", post(widget_config))
        .route(
            "/api/v1/widget/conversations",
            get(list_or_show_conversations).post(create_conversation),
        )
        .route(
            "/api/v1/widget/messages",
            get(list_messages).post(create_message),
        )
        .route(
            "/api/v1/widget/contact",
            get(get_contact).patch(update_contact),
        )
        .route("/api/v1/widget/contact/set_user", patch(set_user))
        .route("/api/v1/widget/events", post(create_event))
}

#[derive(Debug, Serialize, Deserialize)]
pub struct WidgetClaims {
    pub sub: i32,
    pub contact_inbox_id: i64,
    pub inbox_id: i32,
    pub account_id: i32,
    pub source_id: String,
    pub pubsub_token: String,
    pub exp: usize,
}

pub struct WidgetAuth {
    pub contact_id: i32,
    pub contact_inbox_id: i64,
    pub inbox_id: i32,
    pub account_id: i32,
    pub source_id: String,
    pub pubsub_token: String,
}

fn sign_widget_jwt(
    contact_id: i32,
    ci: &ContactInbox,
    account_id: i32,
    secret: &str,
) -> AppResult<String> {
    let exp = (Utc::now() + Duration::days(180)).timestamp() as usize;
    let claims = WidgetClaims {
        sub: contact_id,
        contact_inbox_id: ci.id,
        inbox_id: ci.inbox_id,
        account_id,
        source_id: ci.source_id.clone(),
        pubsub_token: ci.pubsub_token.clone(),
        exp,
    };
    encode(
        &Header::default(),
        &claims,
        &EncodingKey::from_secret(secret.as_bytes()),
    )
    .map_err(|e| AppError::Internal(anyhow::anyhow!("Widget JWT encode failed: {}", e)))
}

#[derive(sqlx::FromRow)]
struct FallbackCiRow {
    id: i64,
    contact_id: i32,
    inbox_id: i32,
    source_id: String,
    pubsub_token: String,
    account_id: i32,
}

impl FromRequestParts<AppState> for WidgetAuth {
    type Rejection = AppError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let token = parts
            .headers
            .get("X-Auth-Token")
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| AppError::Unauthorized("Missing X-Auth-Token".to_string()))?;

        if let Ok(token_data) = decode::<WidgetClaims>(
            token,
            &DecodingKey::from_secret(state.config.jwt_secret.as_bytes()),
            &Validation::default(),
        ) {
            let c = token_data.claims;
            let row = sqlx::query_as::<_, ContactInbox>(
                "SELECT * FROM contact_inboxes WHERE id = $1 AND inbox_id = $2",
            )
            .bind(c.contact_inbox_id)
            .bind(c.inbox_id)
            .fetch_optional(&state.db)
            .await?;
            if let Some(ci) = row {
                return Ok(WidgetAuth {
                    contact_id: ci.contact_id,
                    contact_inbox_id: ci.id,
                    inbox_id: ci.inbox_id,
                    account_id: c.account_id,
                    source_id: ci.source_id,
                    pubsub_token: ci.pubsub_token,
                });
            }
        }

        // Fallback: pubsub_token lookup
        let fb = sqlx::query_as::<_, FallbackCiRow>(
            r#"
            SELECT ci.id, ci.contact_id, ci.inbox_id, ci.source_id, ci.pubsub_token, i.account_id
            FROM contact_inboxes ci
            INNER JOIN inboxes i ON i.id = ci.inbox_id
            WHERE ci.pubsub_token = $1
            LIMIT 1
            "#,
        )
        .bind(token)
        .fetch_optional(&state.db)
        .await?
        .ok_or_else(|| AppError::Unauthorized("Invalid X-Auth-Token".to_string()))?;

        Ok(WidgetAuth {
            contact_id: fb.contact_id,
            contact_inbox_id: fb.id,
            inbox_id: fb.inbox_id,
            account_id: fb.account_id,
            source_id: fb.source_id,
            pubsub_token: fb.pubsub_token,
        })
    }
}

#[derive(Debug, Deserialize)]
struct WidgetConfigRequest {
    website_token: String,
}

async fn widget_config(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
    Json(payload): Json<WidgetConfigRequest>,
) -> AppResult<Json<Value>> {
    let cw = sqlx::query_as::<_, ChannelWebWidget>(
        "SELECT * FROM channel_web_widgets WHERE website_token = $1 LIMIT 1",
    )
    .bind(payload.website_token.trim())
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| AppError::NotFound("Widget not found".to_string()))?;

    let inbox = sqlx::query_as::<_, Inbox>(
        "SELECT * FROM inboxes WHERE channel_type = 'Channel::WebWidget' AND channel_id = $1 LIMIT 1",
    )
    .bind(cw.id)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| AppError::NotFound("Inbox not found".to_string()))?;

    let mut existing_ci: Option<(Contact, ContactInbox)> = None;
    if let Some(tok) = headers
        .get("X-Auth-Token")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if let Ok(decoded) = decode::<WidgetClaims>(
            tok,
            &DecodingKey::from_secret(state.config.jwt_secret.as_bytes()),
            &Validation::default(),
        ) {
            if decoded.claims.inbox_id == inbox.id {
                if let Some(ci) = sqlx::query_as::<_, ContactInbox>(
                    "SELECT * FROM contact_inboxes WHERE id = $1 AND inbox_id = $2",
                )
                .bind(decoded.claims.contact_inbox_id)
                .bind(inbox.id)
                .fetch_optional(&state.db)
                .await?
                {
                    if let Some(c) =
                        sqlx::query_as::<_, Contact>("SELECT * FROM contacts WHERE id = $1")
                            .bind(ci.contact_id)
                            .fetch_optional(&state.db)
                            .await?
                    {
                        existing_ci = Some((c, ci));
                    }
                }
            }
        }
    }

    let (contact, ci) = if let Some(pair) = existing_ci {
        pair
    } else {
        let mut tx = state.db.begin().await?;
        let contact = sqlx::query_as::<_, Contact>(
            "INSERT INTO contacts (name, account_id, contact_type, last_activity_at) VALUES ('', $1, 0, NOW()) RETURNING *",
        )
        .bind(inbox.account_id)
        .fetch_one(&mut *tx)
        .await?;

        let source_id = uuid::Uuid::new_v4().to_string();
        let ci = sqlx::query_as::<_, ContactInbox>(
            "INSERT INTO contact_inboxes (contact_id, inbox_id, source_id) VALUES ($1, $2, $3) RETURNING *",
        )
        .bind(contact.id)
        .bind(inbox.id)
        .bind(source_id)
        .fetch_one(&mut *tx)
        .await?;

        tx.commit().await?;
        (contact, ci)
    };

    let auth_token = sign_widget_jwt(contact.id, &ci, inbox.account_id, &state.config.jwt_secret)?;

    Ok(Json(json!({
        "website_channel_config": {
            "widget_color": cw.widget_color,
            "website_token": cw.website_token,
            "welcome_title": cw.welcome_title,
            "welcome_tagline": cw.welcome_tagline,
            "pre_chat_form_enabled": cw.pre_chat_form_enabled,
            "pre_chat_form_options": cw.pre_chat_form_options,
            "hmac_mandatory": cw.hmac_mandatory,
            "reply_time": reply_time_str(cw.reply_time),
            "working_hours_enabled": inbox.working_hours_enabled,
            "out_of_office_message": inbox.out_of_office_message,
            "csat_survey_enabled": inbox.csat_survey_enabled,
            "enabled_features": ["attachments", "emoji_picker", "end_conversation"]
        },
        "contact": {
            "id": contact.id,
            "name": contact.name,
            "email": contact.email,
            "phone_number": contact.phone_number,
            "identifier": contact.identifier,
            "pubsub_token": ci.pubsub_token,
            "auth_token": auth_token
        },
        "auth_token": auth_token,
        "global_config": {
            "LOGO_THUMBNAIL": "",
            "BRAND_NAME": "Ferrum"
        }
    })))
}

async fn find_latest_widget_conversation(
    db: &sqlx::PgPool,
    auth: &WidgetAuth,
) -> AppResult<Option<Conversation>> {
    let conv = sqlx::query_as::<_, Conversation>(
        "SELECT * FROM conversations WHERE account_id = $1 AND inbox_id = $2 AND contact_inbox_id = $3 ORDER BY id DESC LIMIT 1",
    )
    .bind(auth.account_id)
    .bind(auth.inbox_id)
    .bind(auth.contact_inbox_id)
    .fetch_optional(db)
    .await?;
    Ok(conv)
}

#[derive(Debug, Deserialize)]
struct WidgetMessageBody {
    content: Option<String>,
    echo_id: Option<String>,
}

#[derive(Debug, Deserialize)]
struct WidgetCreateConversationRequest {
    message: Option<WidgetMessageBody>,
    custom_attributes: Option<Value>,
}

async fn create_conversation(
    State(state): State<AppState>,
    auth: WidgetAuth,
    body: Option<Json<WidgetCreateConversationRequest>>,
) -> AppResult<Json<Value>> {
    let req = body.map(|b| b.0).unwrap_or(WidgetCreateConversationRequest {
        message: None,
        custom_attributes: None,
    });

    let conv = sqlx::query_as::<_, Conversation>(
        r#"
        INSERT INTO conversations (account_id, inbox_id, contact_id, contact_inbox_id, status, custom_attributes, display_id)
        VALUES ($1, $2, $3, $4, 0, $5, 0)
        RETURNING *
        "#,
    )
    .bind(auth.account_id)
    .bind(auth.inbox_id)
    .bind(auth.contact_id)
    .bind(auth.contact_inbox_id)
    .bind(req.custom_attributes.unwrap_or_else(|| json!({})))
    .fetch_one(&state.db)
    .await?;

    let mut messages = Vec::new();
    if let Some(m) = req.message {
        if let Some(content) = m.content.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            let msg_view = create_message_internal(
                &state,
                CreateMessageParams {
                    account_id: auth.account_id,
                    inbox_id: auth.inbox_id,
                    conversation_id: conv.id,
                    conversation_display_id: conv.display_id,
                    content: Some(content.to_string()),
                    message_type: MessageType::Incoming,
                    private: false,
                    content_type: ContentType::Text,
                    content_attributes: json!({}),
                    echo_id: m.echo_id,
                    sender_type: Some("Contact".to_string()),
                    sender_id: Some(auth.contact_id as i64),
                    source_id: None,
                    attachments: Vec::new(),
                },
            )
            .await?;
            messages.push(msg_view);
        }
    }

    let resp = json!({
        "id": conv.display_id,
        "display_id": conv.display_id,
        "inbox_id": conv.inbox_id,
        "status": ConversationStatus::from_i32(conv.status).as_str(),
        "contact_inbox_id": conv.contact_inbox_id,
        "messages": messages,
        "created_at": conv.created_at.timestamp()
    });

    automation::evaluate_and_run(&state, auth.account_id, "conversation_created", conv.id, None)
        .await;

    let _ = state.tx.send(WsEvent::new(
        "conversation.created",
        json!({ "account_id": auth.account_id, "conversation": &resp }),
    ));
    webhooks::dispatch_event(
        &state,
        auth.account_id,
        Some(auth.inbox_id),
        "conversation_created",
        resp.clone(),
    );

    Ok(Json(resp))
}

async fn list_or_show_conversations(
    State(state): State<AppState>,
    auth: WidgetAuth,
) -> AppResult<Json<Value>> {
    let Some(conv) = find_latest_widget_conversation(&state.db, &auth).await? else {
        return Ok(Json(json!(null)));
    };

    let msgs = sqlx::query_as::<_, Message>(
        "SELECT * FROM messages WHERE conversation_id = $1 AND private = FALSE ORDER BY created_at ASC, id ASC",
    )
    .bind(conv.id)
    .fetch_all(&state.db)
    .await?;

    let mut views = Vec::with_capacity(msgs.len());
    for m in msgs {
        views.push(build_message_view(&state.db, m, Some(conv.display_id)).await?);
    }

    Ok(Json(json!({
        "id": conv.display_id,
        "display_id": conv.display_id,
        "inbox_id": conv.inbox_id,
        "status": ConversationStatus::from_i32(conv.status).as_str(),
        "contact_inbox_id": conv.contact_inbox_id,
        "messages": views,
        "created_at": conv.created_at.timestamp()
    })))
}

#[derive(Debug, Deserialize)]
struct WidgetCreateMessageRequest {
    message: Option<WidgetMessageBody>,
    content: Option<String>,
    echo_id: Option<String>,
}

async fn create_message(
    State(state): State<AppState>,
    auth: WidgetAuth,
    Json(payload): Json<WidgetCreateMessageRequest>,
) -> AppResult<Json<MessageView>> {
    let (content, echo_id) = if let Some(m) = payload.message {
        (m.content.or(payload.content), m.echo_id.or(payload.echo_id))
    } else {
        (payload.content, payload.echo_id)
    };

    let mut created_conv = false;
    let conv = if let Some(c) = find_latest_widget_conversation(&state.db, &auth).await? {
        c
    } else {
        created_conv = true;
        sqlx::query_as::<_, Conversation>(
            r#"
            INSERT INTO conversations (account_id, inbox_id, contact_id, contact_inbox_id, status, display_id)
            VALUES ($1, $2, $3, $4, 0, 0)
            RETURNING *
            "#,
        )
        .bind(auth.account_id)
        .bind(auth.inbox_id)
        .bind(auth.contact_id)
        .bind(auth.contact_inbox_id)
        .fetch_one(&state.db)
        .await?
    };

    let view = create_message_internal(
        &state,
        CreateMessageParams {
            account_id: auth.account_id,
            inbox_id: auth.inbox_id,
            conversation_id: conv.id,
            conversation_display_id: conv.display_id,
            content,
            message_type: MessageType::Incoming,
            private: false,
            content_type: ContentType::Text,
            content_attributes: json!({}),
            echo_id,
            sender_type: Some("Contact".to_string()),
            sender_id: Some(auth.contact_id as i64),
            source_id: None,
            attachments: Vec::new(),
        },
    )
    .await?;

    if created_conv {
        automation::evaluate_and_run(&state, auth.account_id, "conversation_created", conv.id, None)
            .await;
    }
    automation::evaluate_and_run(
        &state,
        auth.account_id,
        "message_created",
        conv.id,
        Some(view.id),
    )
    .await;

    Ok(Json(view))
}

async fn list_messages(
    State(state): State<AppState>,
    auth: WidgetAuth,
) -> AppResult<Json<Value>> {
    let Some(conv) = find_latest_widget_conversation(&state.db, &auth).await? else {
        return Ok(Json(json!({ "payload": [], "meta": {} })));
    };

    let msgs = sqlx::query_as::<_, Message>(
        "SELECT * FROM messages WHERE conversation_id = $1 AND private = FALSE ORDER BY created_at ASC, id ASC",
    )
    .bind(conv.id)
    .fetch_all(&state.db)
    .await?;

    let mut views = Vec::with_capacity(msgs.len());
    for m in msgs {
        views.push(build_message_view(&state.db, m, Some(conv.display_id)).await?);
    }

    Ok(Json(json!({
        "payload": views,
        "meta": {}
    })))
}

async fn get_contact(
    State(state): State<AppState>,
    auth: WidgetAuth,
) -> AppResult<Json<Value>> {
    let c = sqlx::query_as::<_, Contact>("SELECT * FROM contacts WHERE id = $1")
        .bind(auth.contact_id)
        .fetch_optional(&state.db)
        .await?
        .ok_or_else(|| AppError::NotFound("Contact not found".to_string()))?;

    Ok(Json(json!({
        "id": c.id,
        "name": c.name,
        "email": c.email,
        "phone_number": c.phone_number,
        "identifier": c.identifier,
        "pubsub_token": auth.pubsub_token,
        "custom_attributes": c.custom_attributes
    })))
}

#[derive(Debug, Deserialize)]
struct WidgetUpdateContactRequest {
    name: Option<String>,
    email: Option<String>,
    phone_number: Option<String>,
    custom_attributes: Option<Value>,
}

async fn update_contact(
    State(state): State<AppState>,
    auth: WidgetAuth,
    Json(payload): Json<WidgetUpdateContactRequest>,
) -> AppResult<Json<Value>> {
    let updated = sqlx::query_as::<_, Contact>(
        r#"
        UPDATE contacts
        SET name = COALESCE($1, name),
            email = COALESCE($2, email),
            phone_number = COALESCE($3, phone_number),
            custom_attributes = COALESCE($4, custom_attributes),
            updated_at = NOW()
        WHERE id = $5
        RETURNING *
        "#,
    )
    .bind(payload.name.as_deref().map(str::trim))
    .bind(payload.email.as_deref().map(str::trim))
    .bind(payload.phone_number.as_deref().map(str::trim))
    .bind(payload.custom_attributes)
    .bind(auth.contact_id)
    .fetch_one(&state.db)
    .await?;

    Ok(Json(json!({
        "id": updated.id,
        "name": updated.name,
        "email": updated.email,
        "phone_number": updated.phone_number,
        "identifier": updated.identifier,
        "pubsub_token": auth.pubsub_token,
        "custom_attributes": updated.custom_attributes
    })))
}

#[derive(Debug, Deserialize)]
struct SetUserRequest {
    identifier: String,
    identifier_hash: Option<String>,
    name: Option<String>,
    email: Option<String>,
    phone_number: Option<String>,
    custom_attributes: Option<Value>,
}

async fn set_user(
    State(state): State<AppState>,
    auth: WidgetAuth,
    Json(payload): Json<SetUserRequest>,
) -> AppResult<Json<Value>> {
    let identifier = payload.identifier.trim().to_string();
    if identifier.is_empty() {
        return Err(AppError::UnprocessableEntity(
            "Identifier cannot be empty".to_string(),
        ));
    }

    let cw = sqlx::query_as::<_, ChannelWebWidget>(
        r#"
        SELECT cw.* FROM channel_web_widgets cw
        INNER JOIN inboxes i ON i.channel_type = 'Channel::WebWidget' AND i.channel_id = cw.id
        WHERE i.id = $1
        LIMIT 1
        "#,
    )
    .bind(auth.inbox_id)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| AppError::NotFound("Widget channel not found".to_string()))?;

    let mut hmac_verified = false;
    if cw.hmac_mandatory {
        let Some(hash) = payload.identifier_hash.as_deref() else {
            return Err(AppError::Unauthorized(
                "HMAC failed: Invalid Identifier Hash Provided".to_string(),
            ));
        };
        if !verify_hmac_sha256(&cw.hmac_token, &identifier, hash) {
            return Err(AppError::Unauthorized(
                "HMAC failed: Invalid Identifier Hash Provided".to_string(),
            ));
        }
        hmac_verified = true;
    } else if let Some(hash) = payload.identifier_hash.as_deref().filter(|s| !s.trim().is_empty()) {
        if !verify_hmac_sha256(&cw.hmac_token, &identifier, hash) {
            return Err(AppError::Unauthorized(
                "HMAC failed: Invalid Identifier Hash Provided".to_string(),
            ));
        }
        hmac_verified = true;
    }

    let mut tx = state.db.begin().await?;

    let target_contact = if hmac_verified {
        sqlx::query_as::<_, Contact>(
            "SELECT * FROM contacts WHERE account_id = $1 AND identifier = $2 LIMIT 1",
        )
        .bind(auth.account_id)
        .bind(&identifier)
        .fetch_optional(&mut *tx)
        .await?
    } else {
        None
    };

    let final_contact_id = if let Some(existing) = target_contact {
        if existing.id != auth.contact_id {
            sqlx::query("UPDATE contact_inboxes SET contact_id = $1, hmac_verified = TRUE, updated_at = NOW() WHERE id = $2")
                .bind(existing.id)
                .bind(auth.contact_inbox_id)
                .execute(&mut *tx)
                .await?;
            sqlx::query("UPDATE conversations SET contact_id = $1, updated_at = NOW() WHERE contact_inbox_id = $2")
                .bind(existing.id)
                .bind(auth.contact_inbox_id)
                .execute(&mut *tx)
                .await?;
        } else {
            sqlx::query("UPDATE contact_inboxes SET hmac_verified = TRUE, updated_at = NOW() WHERE id = $1")
                .bind(auth.contact_inbox_id)
                .execute(&mut *tx)
                .await?;
        }
        existing.id
    } else {
        if hmac_verified {
            sqlx::query("UPDATE contact_inboxes SET hmac_verified = TRUE, updated_at = NOW() WHERE id = $1")
                .bind(auth.contact_inbox_id)
                .execute(&mut *tx)
                .await?;
        }
        auth.contact_id
    };

    let updated = sqlx::query_as::<_, Contact>(
        r#"
        UPDATE contacts
        SET identifier = $1,
            name = COALESCE($2, name),
            email = COALESCE($3, email),
            phone_number = COALESCE($4, phone_number),
            custom_attributes = COALESCE($5, custom_attributes),
            updated_at = NOW()
        WHERE id = $6
        RETURNING *
        "#,
    )
    .bind(&identifier)
    .bind(payload.name.as_deref().map(str::trim).filter(|s| !s.is_empty()))
    .bind(payload.email.as_deref().map(str::trim).filter(|s| !s.is_empty()))
    .bind(payload.phone_number.as_deref().map(str::trim).filter(|s| !s.is_empty()))
    .bind(payload.custom_attributes)
    .bind(final_contact_id)
    .fetch_one(&mut *tx)
    .await
    .map_err(|err| {
        if let sqlx::Error::Database(db_err) = &err {
            if db_err.code().as_deref() == Some("23505") {
                return AppError::UnprocessableEntity(
                    "Email or identifier has already been taken".to_string(),
                );
            }
        }
        AppError::Database(err)
    })?;

    let ci = sqlx::query_as::<_, ContactInbox>("SELECT * FROM contact_inboxes WHERE id = $1")
        .bind(auth.contact_inbox_id)
        .fetch_one(&mut *tx)
        .await?;

    tx.commit().await?;

    let new_token = sign_widget_jwt(updated.id, &ci, auth.account_id, &state.config.jwt_secret)?;

    Ok(Json(json!({
        "id": updated.id,
        "name": updated.name,
        "email": updated.email,
        "phone_number": updated.phone_number,
        "identifier": updated.identifier,
        "pubsub_token": ci.pubsub_token,
        "auth_token": new_token,
        "hmac_verified": ci.hmac_verified,
        "contact": {
            "id": updated.id,
            "name": updated.name,
            "email": updated.email,
            "phone_number": updated.phone_number,
            "identifier": updated.identifier,
            "pubsub_token": ci.pubsub_token,
            "auth_token": new_token
        }
    })))
}

#[derive(Debug, Deserialize)]
struct WidgetEventRequest {
    name: Option<String>,
}

async fn create_event(
    State(state): State<AppState>,
    auth: WidgetAuth,
    Json(payload): Json<WidgetEventRequest>,
) -> AppResult<Json<Value>> {
    let _ = state.tx.send(WsEvent::new(
        "widget.event",
        json!({
            "account_id": auth.account_id,
            "contact_id": auth.contact_id,
            "name": payload.name
        }),
    ));
    Ok(Json(json!({ "ok": true })))
}
