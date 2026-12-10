use crate::api::messages::{build_message_view, create_message_internal, CreateMessageParams};
use crate::services::{automation, webhooks};
use crate::state::AppState;
use axum::{
    extract::{Path, State},
    routing::{get, patch, post},
    Json, Router,
};
use chrono::Utc;
use ferrum_core::{
    error::{AppError, AppResult},
    models::{
        contact::{Contact, ContactInbox},
        conversation::{Conversation, ConversationStatus},
        message::{ContentType, Message, MessageStatus, MessageType, MessageView},
    },
    ws::WsEvent,
};
use hmac::{Hmac, Mac};
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::Sha256;
use sqlx::PgPool;

type HmacSha256 = Hmac<Sha256>;

pub fn router() -> Router<AppState> {
    Router::new()
        .route(
            "/public/api/v1/inboxes/{inbox_identifier}/contacts",
            post(create_contact),
        )
        .route(
            "/public/api/v1/inboxes/{inbox_identifier}/contacts/{source_id}",
            get(get_contact).patch(update_contact),
        )
        .route(
            "/public/api/v1/inboxes/{inbox_identifier}/contacts/{source_id}/conversations",
            get(list_conversations).post(create_conversation),
        )
        .route(
            "/public/api/v1/inboxes/{inbox_identifier}/contacts/{source_id}/conversations/{display_id}",
            get(get_conversation),
        )
        .route(
            "/public/api/v1/inboxes/{inbox_identifier}/contacts/{source_id}/conversations/{display_id}/toggle_status",
            post(toggle_status),
        )
        .route(
            "/public/api/v1/inboxes/{inbox_identifier}/contacts/{source_id}/conversations/{display_id}/toggle_typing",
            post(toggle_typing),
        )
        .route(
            "/public/api/v1/inboxes/{inbox_identifier}/contacts/{source_id}/conversations/{display_id}/update_last_seen",
            post(update_last_seen),
        )
        .route(
            "/public/api/v1/inboxes/{inbox_identifier}/contacts/{source_id}/conversations/{display_id}/messages",
            get(list_messages).post(create_message),
        )
        .route(
            "/public/api/v1/inboxes/{inbox_identifier}/contacts/{source_id}/conversations/{display_id}/messages/{message_id}",
            patch(update_message),
        )
}

pub fn verify_hmac_sha256(secret: &str, data: &str, provided_hex: &str) -> bool {
    let Ok(provided_bytes) = hex::decode(provided_hex.trim()) else {
        return false;
    };
    let Ok(mut mac) = HmacSha256::new_from_slice(secret.as_bytes()) else {
        return false;
    };
    mac.update(data.as_bytes());
    mac.verify_slice(&provided_bytes).is_ok()
}

#[derive(sqlx::FromRow)]
struct PublicInboxInfo {
    inbox_id: i32,
    account_id: i32,
    #[allow(dead_code)]
    channel_type: String,
    #[allow(dead_code)]
    allow_messages_after_resolved: bool,
    hmac_token: Option<String>,
    hmac_mandatory: bool,
}

async fn resolve_public_inbox(db: &PgPool, inbox_identifier: &str) -> AppResult<PublicInboxInfo> {
    sqlx::query_as::<_, PublicInboxInfo>(
        r#"
        SELECT i.id AS inbox_id, i.account_id, i.channel_type, i.allow_messages_after_resolved,
               COALESCE(cw.hmac_token, ca.hmac_token) AS hmac_token,
               COALESCE(cw.hmac_mandatory, ca.hmac_mandatory, FALSE) AS hmac_mandatory
        FROM inboxes i
        LEFT JOIN channel_web_widgets cw
          ON i.channel_type = 'Channel::WebWidget' AND i.channel_id = cw.id
        LEFT JOIN channel_api ca
          ON i.channel_type = 'Channel::Api' AND i.channel_id = ca.id
        WHERE cw.website_token = $1 OR ca.identifier = $1
        LIMIT 1
        "#,
    )
    .bind(inbox_identifier)
    .fetch_optional(db)
    .await?
    .ok_or_else(|| AppError::NotFound("Inbox not found".to_string()))
}

#[derive(sqlx::FromRow)]
struct ContactWithInbox {
    contact_inbox_id: i64,
    contact_id: i32,
    source_id: String,
    hmac_verified: bool,
    pubsub_token: String,
    name: String,
    email: Option<String>,
    phone_number: Option<String>,
    identifier: Option<String>,
    custom_attributes: Value,
}

async fn resolve_contact_inbox(
    db: &PgPool,
    inbox_id: i32,
    source_id: &str,
) -> AppResult<ContactWithInbox> {
    sqlx::query_as::<_, ContactWithInbox>(
        r#"
        SELECT ci.id AS contact_inbox_id, ci.contact_id, ci.source_id,
               ci.hmac_verified, ci.pubsub_token,
               c.name, c.email, c.phone_number, c.identifier, c.custom_attributes
        FROM contact_inboxes ci
        INNER JOIN contacts c ON c.id = ci.contact_id
        WHERE ci.inbox_id = $1 AND ci.source_id = $2
        LIMIT 1
        "#,
    )
    .bind(inbox_id)
    .bind(source_id)
    .fetch_optional(db)
    .await?
    .ok_or_else(|| AppError::NotFound("Contact not found".to_string()))
}

async fn resolve_public_conversation(
    db: &PgPool,
    account_id: i32,
    inbox_id: i32,
    ci: &ContactWithInbox,
    display_id: i32,
) -> AppResult<Conversation> {
    let conv = sqlx::query_as::<_, Conversation>(
        "SELECT * FROM conversations WHERE account_id = $1 AND inbox_id = $2 AND display_id = $3",
    )
    .bind(account_id)
    .bind(inbox_id)
    .bind(display_id)
    .fetch_optional(db)
    .await?
    .ok_or_else(|| AppError::NotFound("Conversation not found".to_string()))?;

    let allowed = conv.contact_inbox_id == Some(ci.contact_inbox_id)
        || (ci.hmac_verified && conv.contact_id == Some(ci.contact_id));
    if !allowed {
        return Err(AppError::NotFound("Conversation not found".to_string()));
    }
    Ok(conv)
}

#[derive(Debug, Deserialize)]
struct PublicCreateContactRequest {
    identifier: Option<String>,
    identifier_hash: Option<String>,
    email: Option<String>,
    name: Option<String>,
    phone_number: Option<String>,
    custom_attributes: Option<Value>,
    source_id: Option<String>,
}

async fn create_contact(
    State(state): State<AppState>,
    Path(inbox_identifier): Path<String>,
    Json(payload): Json<PublicCreateContactRequest>,
) -> AppResult<Json<Value>> {
    let inbox = resolve_public_inbox(&state.db, &inbox_identifier).await?;

    let identifier = payload
        .identifier
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string());
    let email = payload
        .email
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_lowercase());
    let phone = payload
        .phone_number
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string());

    let mut hmac_verified = false;
    if inbox.hmac_mandatory {
        let (Some(ident), Some(hash), Some(secret)) = (
            identifier.as_deref(),
            payload.identifier_hash.as_deref(),
            inbox.hmac_token.as_deref(),
        ) else {
            return Err(AppError::Unauthorized(
                "HMAC failed: Invalid Identifier Hash Provided".to_string(),
            ));
        };
        if !verify_hmac_sha256(secret, ident, hash) {
            return Err(AppError::Unauthorized(
                "HMAC failed: Invalid Identifier Hash Provided".to_string(),
            ));
        }
        hmac_verified = true;
    } else if let (Some(ident), Some(hash), Some(secret)) = (
        identifier.as_deref(),
        payload.identifier_hash.as_deref().filter(|s| !s.trim().is_empty()),
        inbox.hmac_token.as_deref(),
    ) {
        if !verify_hmac_sha256(secret, ident, hash) {
            return Err(AppError::Unauthorized(
                "HMAC failed: Invalid Identifier Hash Provided".to_string(),
            ));
        }
        hmac_verified = true;
    }

    let mut tx = state.db.begin().await?;

    let mut existing_contact: Option<Contact> = None;
    if let Some(ref ident) = identifier {
        existing_contact = sqlx::query_as::<_, Contact>(
            "SELECT * FROM contacts WHERE account_id = $1 AND identifier = $2 LIMIT 1",
        )
        .bind(inbox.account_id)
        .bind(ident)
        .fetch_optional(&mut *tx)
        .await?;
    }
    if existing_contact.is_none() {
        if let Some(ref em) = email {
            existing_contact = sqlx::query_as::<_, Contact>(
                "SELECT * FROM contacts WHERE account_id = $1 AND LOWER(email) = LOWER($2) LIMIT 1",
            )
            .bind(inbox.account_id)
            .bind(em)
            .fetch_optional(&mut *tx)
            .await?;
        }
    }

    let contact = if let Some(c) = existing_contact {
        let new_name = payload
            .name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string())
            .unwrap_or(c.name);
        sqlx::query_as::<_, Contact>(
            r#"
            UPDATE contacts
            SET name = $1,
                email = COALESCE($2, email),
                phone_number = COALESCE($3, phone_number),
                identifier = COALESCE($4, identifier),
                custom_attributes = COALESCE($5, custom_attributes),
                last_activity_at = NOW(),
                updated_at = NOW()
            WHERE id = $6
            RETURNING *
            "#,
        )
        .bind(new_name)
        .bind(email.as_deref())
        .bind(phone.as_deref())
        .bind(identifier.as_deref())
        .bind(payload.custom_attributes)
        .bind(c.id)
        .fetch_one(&mut *tx)
        .await?
    } else {
        sqlx::query_as::<_, Contact>(
            r#"
            INSERT INTO contacts (
                name, email, phone_number, identifier, custom_attributes, account_id, last_activity_at
            )
            VALUES ($1, $2, $3, $4, $5, $6, NOW())
            RETURNING *
            "#,
        )
        .bind(payload.name.unwrap_or_default().trim())
        .bind(email.as_deref())
        .bind(phone.as_deref())
        .bind(identifier.as_deref())
        .bind(payload.custom_attributes.unwrap_or_else(|| json!({})))
        .bind(inbox.account_id)
        .fetch_one(&mut *tx)
        .await?
    };

    let source_id = payload
        .source_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());

    let ci = sqlx::query_as::<_, ContactInbox>(
        r#"
        INSERT INTO contact_inboxes (contact_id, inbox_id, source_id, hmac_verified)
        VALUES ($1, $2, $3, $4)
        ON CONFLICT (inbox_id, source_id) DO UPDATE
        SET hmac_verified = EXCLUDED.hmac_verified OR contact_inboxes.hmac_verified,
            updated_at = NOW()
        RETURNING *
        "#,
    )
    .bind(contact.id)
    .bind(inbox.inbox_id)
    .bind(&source_id)
    .bind(hmac_verified)
    .fetch_one(&mut *tx)
    .await?;

    tx.commit().await?;

    Ok(Json(json!({
        "id": contact.id,
        "source_id": ci.source_id,
        "pubsub_token": ci.pubsub_token,
        "hmac_verified": ci.hmac_verified,
        "name": contact.name,
        "email": contact.email,
        "phone_number": contact.phone_number,
        "identifier": contact.identifier,
        "custom_attributes": contact.custom_attributes
    })))
}

async fn get_contact(
    State(state): State<AppState>,
    Path((inbox_identifier, source_id)): Path<(String, String)>,
) -> AppResult<Json<Value>> {
    let inbox = resolve_public_inbox(&state.db, &inbox_identifier).await?;
    let ci = resolve_contact_inbox(&state.db, inbox.inbox_id, &source_id).await?;

    Ok(Json(json!({
        "id": ci.contact_id,
        "source_id": ci.source_id,
        "pubsub_token": ci.pubsub_token,
        "hmac_verified": ci.hmac_verified,
        "name": ci.name,
        "email": ci.email,
        "phone_number": ci.phone_number,
        "identifier": ci.identifier,
        "custom_attributes": ci.custom_attributes
    })))
}

#[derive(Debug, Deserialize)]
struct PublicUpdateContactRequest {
    name: Option<String>,
    email: Option<String>,
    phone_number: Option<String>,
    custom_attributes: Option<Value>,
}

async fn update_contact(
    State(state): State<AppState>,
    Path((inbox_identifier, source_id)): Path<(String, String)>,
    Json(payload): Json<PublicUpdateContactRequest>,
) -> AppResult<Json<Value>> {
    let inbox = resolve_public_inbox(&state.db, &inbox_identifier).await?;
    let ci = resolve_contact_inbox(&state.db, inbox.inbox_id, &source_id).await?;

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
    .bind(ci.contact_id)
    .fetch_one(&state.db)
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

    Ok(Json(json!({
        "id": updated.id,
        "source_id": ci.source_id,
        "pubsub_token": ci.pubsub_token,
        "hmac_verified": ci.hmac_verified,
        "name": updated.name,
        "email": updated.email,
        "phone_number": updated.phone_number,
        "identifier": updated.identifier,
        "custom_attributes": updated.custom_attributes
    })))
}

async fn build_public_conv_json(db: &PgPool, conv: &Conversation) -> AppResult<Value> {
    let msgs = sqlx::query_as::<_, Message>(
        "SELECT * FROM messages WHERE conversation_id = $1 AND private = FALSE ORDER BY created_at ASC, id ASC",
    )
    .bind(conv.id)
    .fetch_all(db)
    .await?;

    let mut msg_views: Vec<MessageView> = Vec::with_capacity(msgs.len());
    for m in msgs {
        msg_views.push(build_message_view(db, m, Some(conv.display_id)).await?);
    }

    Ok(json!({
        "id": conv.display_id,
        "display_id": conv.display_id,
        "inbox_id": conv.inbox_id,
        "status": ConversationStatus::from_i32(conv.status).as_str(),
        "contact_id": conv.contact_id,
        "custom_attributes": conv.custom_attributes,
        "messages": msg_views,
        "created_at": conv.created_at.timestamp(),
        "updated_at": conv.updated_at.timestamp()
    }))
}

async fn list_conversations(
    State(state): State<AppState>,
    Path((inbox_identifier, source_id)): Path<(String, String)>,
) -> AppResult<Json<Vec<Value>>> {
    let inbox = resolve_public_inbox(&state.db, &inbox_identifier).await?;
    let ci = resolve_contact_inbox(&state.db, inbox.inbox_id, &source_id).await?;

    let convs = if ci.hmac_verified {
        sqlx::query_as::<_, Conversation>(
            "SELECT * FROM conversations WHERE account_id = $1 AND inbox_id = $2 AND contact_id = $3 ORDER BY last_activity_at DESC, display_id DESC",
        )
        .bind(inbox.account_id)
        .bind(inbox.inbox_id)
        .bind(ci.contact_id)
        .fetch_all(&state.db)
        .await?
    } else {
        sqlx::query_as::<_, Conversation>(
            "SELECT * FROM conversations WHERE account_id = $1 AND inbox_id = $2 AND contact_inbox_id = $3 ORDER BY last_activity_at DESC, display_id DESC",
        )
        .bind(inbox.account_id)
        .bind(inbox.inbox_id)
        .bind(ci.contact_inbox_id)
        .fetch_all(&state.db)
        .await?
    };

    let mut out = Vec::with_capacity(convs.len());
    for c in &convs {
        out.push(build_public_conv_json(&state.db, c).await?);
    }
    Ok(Json(out))
}

#[derive(Debug, Deserialize)]
struct PublicCreateConversationRequest {
    custom_attributes: Option<Value>,
}

async fn create_conversation(
    State(state): State<AppState>,
    Path((inbox_identifier, source_id)): Path<(String, String)>,
    body: Option<Json<PublicCreateConversationRequest>>,
) -> AppResult<Json<Value>> {
    let inbox = resolve_public_inbox(&state.db, &inbox_identifier).await?;
    let ci = resolve_contact_inbox(&state.db, inbox.inbox_id, &source_id).await?;
    let custom_attrs = body
        .and_then(|b| b.0.custom_attributes)
        .unwrap_or_else(|| json!({}));

    let conv = sqlx::query_as::<_, Conversation>(
        r#"
        INSERT INTO conversations (account_id, inbox_id, contact_id, contact_inbox_id, status, custom_attributes, display_id)
        VALUES ($1, $2, $3, $4, 0, $5, 0)
        RETURNING *
        "#,
    )
    .bind(inbox.account_id)
    .bind(inbox.inbox_id)
    .bind(ci.contact_id)
    .bind(ci.contact_inbox_id)
    .bind(custom_attrs)
    .fetch_one(&state.db)
    .await?;

    automation::evaluate_and_run(&state, inbox.account_id, "conversation_created", conv.id, None)
        .await;

    let view = build_public_conv_json(&state.db, &conv).await?;
    let _ = state.tx.send(WsEvent::new(
        "conversation.created",
        json!({ "account_id": inbox.account_id, "conversation": &view }),
    ));
    webhooks::dispatch_event(
        &state,
        inbox.account_id,
        Some(inbox.inbox_id),
        "conversation_created",
        view.clone(),
    );

    Ok(Json(view))
}

async fn get_conversation(
    State(state): State<AppState>,
    Path((inbox_identifier, source_id, display_id)): Path<(String, String, i32)>,
) -> AppResult<Json<Value>> {
    let inbox = resolve_public_inbox(&state.db, &inbox_identifier).await?;
    let ci = resolve_contact_inbox(&state.db, inbox.inbox_id, &source_id).await?;
    let conv =
        resolve_public_conversation(&state.db, inbox.account_id, inbox.inbox_id, &ci, display_id)
            .await?;

    let view = build_public_conv_json(&state.db, &conv).await?;
    Ok(Json(view))
}

async fn toggle_status(
    State(state): State<AppState>,
    Path((inbox_identifier, source_id, display_id)): Path<(String, String, i32)>,
) -> AppResult<Json<Value>> {
    let inbox = resolve_public_inbox(&state.db, &inbox_identifier).await?;
    let ci = resolve_contact_inbox(&state.db, inbox.inbox_id, &source_id).await?;
    let conv =
        resolve_public_conversation(&state.db, inbox.account_id, inbox.inbox_id, &ci, display_id)
            .await?;

    let new_status = if conv.status == ConversationStatus::Resolved as i32 {
        ConversationStatus::Open
    } else {
        ConversationStatus::Resolved
    };

    sqlx::query(
        "UPDATE conversations SET status = $1, status_changed_at = NOW(), updated_at = NOW() WHERE id = $2",
    )
    .bind(new_status as i32)
    .bind(conv.id)
    .execute(&state.db)
    .await?;

    if new_status == ConversationStatus::Resolved
        && conv.status != ConversationStatus::Resolved as i32
    {
        let res_secs = (Utc::now() - conv.created_at).num_seconds().max(0) as f64;
        sqlx::query(
            r#"
            INSERT INTO reporting_events (
                name, value, value_in_business_hours, account_id, inbox_id,
                user_id, conversation_id, event_start_time, event_end_time
            )
            VALUES ('conversation_resolved', $1, $1, $2, $3, $4, $5, $6, NOW())
            "#,
        )
        .bind(res_secs)
        .bind(inbox.account_id)
        .bind(inbox.inbox_id)
        .bind(conv.assignee_id)
        .bind(conv.id)
        .bind(conv.created_at)
        .execute(&state.db)
        .await?;

        automation::evaluate_and_run(&state, inbox.account_id, "conversation_resolved", conv.id, None)
            .await;
    } else if new_status == ConversationStatus::Open {
        automation::evaluate_and_run(&state, inbox.account_id, "conversation_opened", conv.id, None)
            .await;
    }

    let status_str = new_status.as_str();
    let _ = state.tx.send(WsEvent::new(
        "conversation.status_changed",
        json!({
            "account_id": inbox.account_id,
            "id": conv.id,
            "display_id": conv.display_id,
            "status": status_str
        }),
    ));
    webhooks::dispatch_event(
        &state,
        inbox.account_id,
        Some(inbox.inbox_id),
        "conversation_status_changed",
        json!({
            "account_id": inbox.account_id,
            "id": conv.id,
            "display_id": conv.display_id,
            "status": status_str
        }),
    );
    if new_status == ConversationStatus::Resolved {
        webhooks::dispatch_event(
            &state,
            inbox.account_id,
            Some(inbox.inbox_id),
            "conversation_resolved",
            json!({
                "account_id": inbox.account_id,
                "id": conv.id,
                "display_id": conv.display_id,
                "status": status_str
            }),
        );
    }

    Ok(Json(json!({
        "id": conv.display_id,
        "status": status_str
    })))
}

#[derive(Debug, Deserialize)]
struct PublicToggleTypingRequest {
    typing_status: String,
}

async fn toggle_typing(
    State(state): State<AppState>,
    Path((inbox_identifier, source_id, display_id)): Path<(String, String, i32)>,
    Json(payload): Json<PublicToggleTypingRequest>,
) -> AppResult<Json<Value>> {
    let inbox = resolve_public_inbox(&state.db, &inbox_identifier).await?;
    let ci = resolve_contact_inbox(&state.db, inbox.inbox_id, &source_id).await?;
    let conv =
        resolve_public_conversation(&state.db, inbox.account_id, inbox.inbox_id, &ci, display_id)
            .await?;

    let event_name = if payload.typing_status.trim().eq_ignore_ascii_case("on") {
        "conversation.typing_on"
    } else {
        "conversation.typing_off"
    };

    let _ = state.tx.send(WsEvent::new(
        event_name,
        json!({
            "account_id": inbox.account_id,
            "conversation": { "id": conv.id, "display_id": conv.display_id },
            "user": { "id": ci.contact_id, "name": ci.name, "type": "contact" }
        }),
    ));

    Ok(Json(json!({ "ok": true })))
}

async fn update_last_seen(
    State(state): State<AppState>,
    Path((inbox_identifier, source_id, display_id)): Path<(String, String, i32)>,
) -> AppResult<Json<Value>> {
    let inbox = resolve_public_inbox(&state.db, &inbox_identifier).await?;
    let ci = resolve_contact_inbox(&state.db, inbox.inbox_id, &source_id).await?;
    let conv =
        resolve_public_conversation(&state.db, inbox.account_id, inbox.inbox_id, &ci, display_id)
            .await?;

    sqlx::query(
        "UPDATE conversations SET contact_last_seen_at = NOW(), updated_at = NOW() WHERE id = $1",
    )
    .bind(conv.id)
    .execute(&state.db)
    .await?;

    Ok(Json(json!({ "ok": true })))
}

async fn list_messages(
    State(state): State<AppState>,
    Path((inbox_identifier, source_id, display_id)): Path<(String, String, i32)>,
) -> AppResult<Json<Vec<MessageView>>> {
    let inbox = resolve_public_inbox(&state.db, &inbox_identifier).await?;
    let ci = resolve_contact_inbox(&state.db, inbox.inbox_id, &source_id).await?;
    let conv =
        resolve_public_conversation(&state.db, inbox.account_id, inbox.inbox_id, &ci, display_id)
            .await?;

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

    Ok(Json(views))
}

#[derive(Debug, Deserialize)]
struct PublicCreateMessageRequest {
    content: Option<String>,
    echo_id: Option<String>,
}

async fn create_message(
    State(state): State<AppState>,
    Path((inbox_identifier, source_id, display_id)): Path<(String, String, i32)>,
    Json(payload): Json<PublicCreateMessageRequest>,
) -> AppResult<Json<MessageView>> {
    let inbox = resolve_public_inbox(&state.db, &inbox_identifier).await?;
    let ci = resolve_contact_inbox(&state.db, inbox.inbox_id, &source_id).await?;
    let conv =
        resolve_public_conversation(&state.db, inbox.account_id, inbox.inbox_id, &ci, display_id)
            .await?;

    let view = create_message_internal(
        &state,
        CreateMessageParams {
            account_id: inbox.account_id,
            inbox_id: inbox.inbox_id,
            conversation_id: conv.id,
            conversation_display_id: conv.display_id,
            content: payload.content,
            message_type: MessageType::Incoming,
            private: false,
            content_type: ContentType::Text,
            content_attributes: json!({}),
            echo_id: payload.echo_id,
            sender_type: Some("Contact".to_string()),
            sender_id: Some(ci.contact_id as i64),
            source_id: None,
            attachments: Vec::new(),
        },
    )
    .await?;

    automation::evaluate_and_run(
        &state,
        inbox.account_id,
        "message_created",
        conv.id,
        Some(view.id),
    )
    .await;

    Ok(Json(view))
}

#[derive(Debug, Deserialize)]
struct PublicUpdateMessageRequest {
    submitted_values: Option<Value>,
    status: Option<String>,
}

async fn update_message(
    State(state): State<AppState>,
    Path((inbox_identifier, source_id, display_id, message_id)): Path<(String, String, i32, i32)>,
    Json(payload): Json<PublicUpdateMessageRequest>,
) -> AppResult<Json<MessageView>> {
    let inbox = resolve_public_inbox(&state.db, &inbox_identifier).await?;
    let ci = resolve_contact_inbox(&state.db, inbox.inbox_id, &source_id).await?;
    let conv =
        resolve_public_conversation(&state.db, inbox.account_id, inbox.inbox_id, &ci, display_id)
            .await?;

    let existing = sqlx::query_as::<_, Message>(
        "SELECT * FROM messages WHERE id = $1 AND conversation_id = $2 AND private = FALSE",
    )
    .bind(message_id)
    .bind(conv.id)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| AppError::NotFound("Message not found".to_string()))?;

    let mut attrs = existing.content_attributes.clone();
    if let Some(sv) = payload.submitted_values {
        if let Some(obj) = attrs.as_object_mut() {
            obj.insert("submitted_values".to_string(), sv);
        }
    }

    let new_status = payload
        .status
        .as_deref()
        .and_then(MessageStatus::from_str_opt)
        .map(|s| s as i32)
        .unwrap_or(existing.status);

    let updated = sqlx::query_as::<_, Message>(
        "UPDATE messages SET content_attributes = $1, status = $2, updated_at = NOW() WHERE id = $3 RETURNING *",
    )
    .bind(attrs)
    .bind(new_status)
    .bind(existing.id)
    .fetch_one(&state.db)
    .await?;

    let view = build_message_view(&state.db, updated, Some(conv.display_id)).await?;
    Ok(Json(view))
}
