use crate::api::auth::{ensure_account_access, ensure_account_member, AuthUser};
use crate::api::conversations::ensure_conversation_access;
use crate::services::{automation, webhooks};
use crate::state::AppState;
use axum::{
    extract::{FromRequest, Multipart, Path, Query, Request, State},
    http::{header, StatusCode},
    response::IntoResponse,
    routing::get,
    Json, Router,
};
use chrono::Utc;
use ferrum_core::{
    error::{AppError, AppResult},
    models::{
        agent_bot::AgentBot,
        contact::Contact,
        conversation::{Conversation, ConversationStatus},
        message::{
            Attachment, AttachmentView, ContentType, FileType, Message, MessageStatus, MessageType,
            MessageView,
        },
        user::User,
    },
    ws::WsEvent,
};
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::PgPool;

pub fn router() -> Router<AppState> {
    Router::new()
        .route(
            "/api/v1/accounts/{account_id}/conversations/{display_id}/messages",
            get(list_messages).post(create_message),
        )
        .route(
            "/api/v1/accounts/{account_id}/conversations/{display_id}/messages/{id}",
            axum::routing::patch(update_message_status).delete(delete_message),
        )
        .route(
            "/api/v1/attachments/{storage_key}/{file_name}",
            get(serve_attachment),
        )
}

pub struct NewAttachmentInput {
    pub file_name: String,
    pub content_type: String,
    pub bytes: Vec<u8>,
}

pub struct CreateMessageParams {
    pub account_id: i32,
    pub inbox_id: i32,
    pub conversation_id: i32,
    pub conversation_display_id: i32,
    pub content: Option<String>,
    pub message_type: MessageType,
    pub private: bool,
    pub content_type: ContentType,
    pub content_attributes: Value,
    pub echo_id: Option<String>,
    pub sender_type: Option<String>,
    pub sender_id: Option<i64>,
    pub source_id: Option<String>,
    pub attachments: Vec<NewAttachmentInput>,
}

pub async fn build_message_view(
    db: &PgPool,
    msg: Message,
    conversation_display_id: Option<i32>,
) -> AppResult<MessageView> {
    let atts = sqlx::query_as::<_, Attachment>(
        "SELECT * FROM attachments WHERE message_id = $1 ORDER BY id ASC",
    )
    .bind(msg.id)
    .fetch_all(db)
    .await?;

    let att_views: Vec<AttachmentView> =
        atts.into_iter().map(AttachmentView::from_attachment).collect();

    let sender = match (msg.sender_type.as_deref(), msg.sender_id) {
        (Some("User"), Some(uid)) => {
            sqlx::query_as::<_, User>("SELECT * FROM users WHERE id = $1")
                .bind(uid as i32)
                .fetch_optional(db)
                .await?
                .map(|u| {
                    json!({
                        "id": u.id,
                        "name": u.name,
                        "available_name": u.display_name.unwrap_or_else(|| u.name.clone()),
                        "email": u.email,
                        "type": "user",
                        "thumbnail": ""
                    })
                })
        }
        (Some("Contact"), Some(cid)) => {
            sqlx::query_as::<_, Contact>("SELECT * FROM contacts WHERE id = $1")
                .bind(cid as i32)
                .fetch_optional(db)
                .await?
                .map(|c| {
                    json!({
                        "id": c.id,
                        "name": c.name,
                        "email": c.email,
                        "phone_number": c.phone_number,
                        "identifier": c.identifier,
                        "type": "contact",
                        "thumbnail": ""
                    })
                })
        }
        (Some("AgentBot"), Some(bid)) => {
            sqlx::query_as::<_, AgentBot>("SELECT * FROM agent_bots WHERE id = $1")
                .bind(bid as i32)
                .fetch_optional(db)
                .await?
                .map(|b| {
                    json!({
                        "id": b.id,
                        "name": b.name,
                        "type": "agent_bot",
                        "thumbnail": ""
                    })
                })
        }
        _ => None,
    };

    Ok(MessageView::from_message(
        msg,
        att_views,
        sender,
        conversation_display_id,
    ))
}

pub async fn create_message_internal(
    state: &AppState,
    params: CreateMessageParams,
) -> AppResult<MessageView> {
    let content_trimmed = params
        .content
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string());

    if let Some(ref c) = content_trimmed {
        if c.chars().count() > 150_000 {
            return Err(AppError::UnprocessableEntity(
                "Message content exceeds 150000 characters".to_string(),
            ));
        }
    }

    if content_trimmed.is_none() && params.attachments.is_empty() {
        return Err(AppError::UnprocessableEntity(
            "Message content or attachments must be provided".to_string(),
        ));
    }

    let mut content_attrs = if params.content_attributes.is_object() {
        params.content_attributes
    } else {
        json!({})
    };
    if let Some(echo_id) = params.echo_id.as_deref().filter(|s| !s.is_empty()) {
        if let Some(obj) = content_attrs.as_object_mut() {
            obj.insert("echo_id".to_string(), Value::String(echo_id.to_string()));
        }
    }

    let mut tx = state.db.begin().await?;

    let conv = sqlx::query_as::<_, Conversation>(
        "SELECT * FROM conversations WHERE id = $1 AND account_id = $2",
    )
    .bind(params.conversation_id)
    .bind(params.account_id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| AppError::NotFound("Conversation not found".to_string()))?;

    let msg = sqlx::query_as::<_, Message>(
        r#"
        INSERT INTO messages (
            content, account_id, inbox_id, conversation_id, message_type,
            private, status, source_id, content_type, content_attributes,
            sender_type, sender_id
        )
        VALUES ($1, $2, $3, $4, $5, $6, 0, $7, $8, $9, $10, $11)
        RETURNING *
        "#,
    )
    .bind(content_trimmed.as_deref())
    .bind(params.account_id)
    .bind(params.inbox_id)
    .bind(params.conversation_id)
    .bind(params.message_type as i32)
    .bind(params.private)
    .bind(params.source_id.as_deref())
    .bind(params.content_type as i32)
    .bind(content_attrs)
    .bind(params.sender_type.as_deref())
    .bind(params.sender_id)
    .fetch_one(&mut *tx)
    .await?;

    if !params.attachments.is_empty() {
        tokio::fs::create_dir_all(&state.config.upload_dir)
            .await
            .map_err(|e| AppError::Internal(anyhow::anyhow!("Failed to create upload dir: {}", e)))?;
    }

    for att in params.attachments {
        let mut safe_name: String = att
            .file_name
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        while safe_name.contains("..") {
            safe_name = safe_name.replace("..", "_");
        }
        let safe_name = if safe_name.is_empty() {
            "file".to_string()
        } else {
            safe_name
        };
        let storage_key = format!("{}_{}", uuid::Uuid::new_v4(), safe_name);
        let file_path = std::path::Path::new(&state.config.upload_dir).join(&storage_key);

        tokio::fs::write(&file_path, &att.bytes)
            .await
            .map_err(|e| AppError::Internal(anyhow::anyhow!("Failed to save attachment: {}", e)))?;

        let extension = std::path::Path::new(&safe_name)
            .extension()
            .and_then(|e| e.to_str())
            .map(|s| s.to_lowercase());
        let file_type = FileType::from_mime(&att.content_type) as i32;
        let byte_size = att.bytes.len() as i64;

        sqlx::query(
            r#"
            INSERT INTO attachments (
                file_type, message_id, account_id, extension, file_name,
                content_type, byte_size, storage_key
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
            "#,
        )
        .bind(file_type)
        .bind(msg.id)
        .bind(params.account_id)
        .bind(extension)
        .bind(&safe_name)
        .bind(&att.content_type)
        .bind(byte_size)
        .bind(&storage_key)
        .execute(&mut *tx)
        .await?;
    }

    // Update conversation timestamps & first_reply_created_at / auto-reopen
    let mut reopened = false;
    if params.message_type == MessageType::Incoming
        && ConversationStatus::from_i32(conv.status) == ConversationStatus::Resolved
    {
        let allow_reopen: bool = sqlx::query_scalar(
            "SELECT allow_messages_after_resolved FROM inboxes WHERE id = $1",
        )
        .bind(params.inbox_id)
        .fetch_optional(&mut *tx)
        .await?
        .unwrap_or(true);

        if allow_reopen {
            reopened = true;
            sqlx::query(
                r#"
                UPDATE conversations
                SET status = 0,
                    status_changed_at = NOW(),
                    last_activity_at = NOW(),
                    last_message_at = NOW(),
                    waiting_since = COALESCE(waiting_since, NOW()),
                    updated_at = NOW()
                WHERE id = $1
                "#,
            )
            .bind(conv.id)
            .execute(&mut *tx)
            .await?;
        }
    }

    if !reopened {
        if params.message_type == MessageType::Outgoing && !params.private {
            sqlx::query(
                r#"
                UPDATE conversations
                SET last_activity_at = NOW(),
                    last_message_at = NOW(),
                    first_reply_created_at = COALESCE(first_reply_created_at, NOW()),
                    waiting_since = NULL,
                    updated_at = NOW()
                WHERE id = $1
                "#,
            )
            .bind(conv.id)
            .execute(&mut *tx)
            .await?;

            let event_user_id = if params.sender_type.as_deref() == Some("User") {
                params.sender_id.map(|id| id as i32)
            } else {
                None
            };

            if conv.first_reply_created_at.is_none() {
                let frt = (Utc::now() - conv.created_at).num_seconds().max(0) as f64;
                sqlx::query(
                    r#"
                    INSERT INTO reporting_events (
                        name, value, value_in_business_hours, account_id, inbox_id,
                        user_id, conversation_id, event_start_time, event_end_time
                    )
                    VALUES ('first_response', $1, $1, $2, $3, $4, $5, $6, NOW())
                    "#,
                )
                .bind(frt)
                .bind(params.account_id)
                .bind(params.inbox_id)
                .bind(event_user_id)
                .bind(conv.id)
                .bind(conv.created_at)
                .execute(&mut *tx)
                .await?;
            }

            if let Some(ws) = conv.waiting_since {
                let rt = (Utc::now() - ws).num_seconds().max(0) as f64;
                sqlx::query(
                    r#"
                    INSERT INTO reporting_events (
                        name, value, value_in_business_hours, account_id, inbox_id,
                        user_id, conversation_id, event_start_time, event_end_time
                    )
                    VALUES ('reply_time', $1, $1, $2, $3, $4, $5, $6, NOW())
                    "#,
                )
                .bind(rt)
                .bind(params.account_id)
                .bind(params.inbox_id)
                .bind(event_user_id)
                .bind(conv.id)
                .bind(ws)
                .execute(&mut *tx)
                .await?;
            }
        } else if params.message_type == MessageType::Incoming {
            sqlx::query(
                r#"
                UPDATE conversations
                SET last_activity_at = NOW(),
                    last_message_at = NOW(),
                    waiting_since = COALESCE(waiting_since, NOW()),
                    updated_at = NOW()
                WHERE id = $1
                "#,
            )
            .bind(conv.id)
            .execute(&mut *tx)
            .await?;
        } else {
            sqlx::query(
                r#"
                UPDATE conversations
                SET last_activity_at = NOW(),
                    last_message_at = NOW(),
                    updated_at = NOW()
                WHERE id = $1
                "#,
            )
            .bind(conv.id)
            .execute(&mut *tx)
            .await?;
        }
    }

    tx.commit().await?;

    let view = build_message_view(&state.db, msg, Some(params.conversation_display_id)).await?;

    if reopened {
        let _ = state.tx.send(WsEvent::new(
            "conversation.status_changed",
            json!({
                "account_id": params.account_id,
                "id": conv.id,
                "display_id": conv.display_id,
                "status": "open"
            }),
        ));
    }

    let view_json = serde_json::to_value(&view).unwrap_or_default();
    let _ = state.tx.send(WsEvent::new("message.created", view_json.clone()));

    webhooks::dispatch_event(
        state,
        params.account_id,
        Some(params.inbox_id),
        "message_created",
        view_json,
    );

    Ok(view)
}

#[derive(Debug, Deserialize)]
struct ListMessagesQuery {
    before: Option<i32>,
    after: Option<i32>,
}

async fn list_messages(
    State(state): State<AppState>,
    auth: AuthUser,
    Path((account_id, display_id)): Path<(i32, i32)>,
    Query(query): Query<ListMessagesQuery>,
) -> AppResult<Json<Value>> {
    let au = ensure_account_member(&state.db, auth.user.id, account_id).await?;

    let conv =
        ensure_conversation_access(&state.db, account_id, display_id, auth.user.id, au.role)
            .await?;

    let rows = match (query.before, query.after) {
        (Some(before), Some(after)) => {
            sqlx::query_as::<_, Message>(
                "SELECT * FROM messages WHERE conversation_id = $1 AND id > $2 AND id < $3 ORDER BY created_at ASC, id ASC",
            )
            .bind(conv.id)
            .bind(after)
            .bind(before)
            .fetch_all(&state.db)
            .await?
        }
        (Some(before), None) => {
            let mut desc = sqlx::query_as::<_, Message>(
                "SELECT * FROM messages WHERE conversation_id = $1 AND id < $2 ORDER BY created_at DESC, id DESC LIMIT 20",
            )
            .bind(conv.id)
            .bind(before)
            .fetch_all(&state.db)
            .await?;
            desc.reverse();
            desc
        }
        (None, Some(after)) => {
            sqlx::query_as::<_, Message>(
                "SELECT * FROM messages WHERE conversation_id = $1 AND id > $2 ORDER BY created_at ASC, id ASC",
            )
            .bind(conv.id)
            .bind(after)
            .fetch_all(&state.db)
            .await?
        }
        (None, None) => {
            sqlx::query_as::<_, Message>(
                "SELECT * FROM messages WHERE conversation_id = $1 ORDER BY created_at ASC, id ASC",
            )
            .bind(conv.id)
            .fetch_all(&state.db)
            .await?
        }
    };

    let mut payload = Vec::with_capacity(rows.len());
    for m in rows {
        payload.push(build_message_view(&state.db, m, Some(conv.display_id)).await?);
    }

    let contact = if let Some(cid) = conv.contact_id {
        sqlx::query_as::<_, Contact>("SELECT * FROM contacts WHERE id = $1")
            .bind(cid)
            .fetch_optional(&state.db)
            .await?
            .map(|c| {
                json!({
                    "id": c.id,
                    "name": c.name,
                    "email": c.email,
                    "phone_number": c.phone_number
                })
            })
    } else {
        None
    };

    let assignee = if let Some(aid) = conv.assignee_id {
        sqlx::query_as::<_, User>("SELECT * FROM users WHERE id = $1")
            .bind(aid)
            .fetch_optional(&state.db)
            .await?
            .map(|u| {
                json!({
                    "id": u.id,
                    "name": u.name,
                    "email": u.email
                })
            })
    } else {
        None
    };

    let labels: Vec<String> = conv
        .cached_label_list
        .as_deref()
        .map(|s| {
            s.split(',')
                .filter(|x| !x.is_empty())
                .map(|x| x.to_string())
                .collect()
        })
        .unwrap_or_default();

    Ok(Json(json!({
        "meta": {
            "labels": labels,
            "additional_attributes": conv.additional_attributes,
            "contact": contact,
            "assignee": assignee,
            "agent_last_seen_at": conv.agent_last_seen_at.map(|t| t.timestamp()),
            "assignee_last_seen_at": conv.assignee_last_seen_at.map(|t| t.timestamp())
        },
        "payload": payload
    })))
}

#[derive(Debug, Deserialize)]
struct CreateMessageJson {
    content: Option<String>,
    message_type: Option<Value>,
    private: Option<bool>,
    content_type: Option<String>,
    content_attributes: Option<Value>,
    echo_id: Option<String>,
}

fn parse_message_type(v: Option<&Value>) -> AppResult<MessageType> {
    match v {
        None | Some(Value::Null) => Ok(MessageType::Outgoing),
        Some(Value::Number(n)) => {
            let i = n
                .as_i64()
                .ok_or_else(|| AppError::UnprocessableEntity("Invalid message_type".to_string()))?;
            match i {
                0 => Ok(MessageType::Incoming),
                1 => Ok(MessageType::Outgoing),
                2 => Ok(MessageType::Activity),
                3 => Ok(MessageType::Template),
                _ => Err(AppError::UnprocessableEntity(format!(
                    "Invalid message_type: {}",
                    i
                ))),
            }
        }
        Some(Value::String(s)) => MessageType::from_str_or_int(s).ok_or_else(|| {
            AppError::UnprocessableEntity(format!("Invalid message_type: {}", s))
        }),
        _ => Err(AppError::UnprocessableEntity(
            "Invalid message_type".to_string(),
        )),
    }
}

async fn create_message(
    State(state): State<AppState>,
    auth: AuthUser,
    Path((account_id, display_id)): Path<(i32, i32)>,
    req: Request,
) -> AppResult<Json<MessageView>> {
    let role = ensure_account_access(&state.db, &auth, account_id).await?;

    let conv =
        ensure_conversation_access(&state.db, account_id, display_id, auth.user.id, role)
            .await?;

    let is_multipart = req
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_lowercase().contains("multipart/form-data"))
        .unwrap_or(false);

    let (content, message_type, private, content_type, content_attributes, echo_id, attachments) =
        if is_multipart {
            let mut multipart = Multipart::from_request(req, &state)
                .await
                .map_err(|e| AppError::BadRequest(format!("Invalid multipart body: {}", e)))?;

            let mut content: Option<String> = None;
            let mut msg_type_str: Option<String> = None;
            let mut private = false;
            let mut content_type_str: Option<String> = None;
            let mut content_attributes = json!({});
            let mut echo_id: Option<String> = None;
            let mut attachments = Vec::new();

            while let Some(field) = multipart
                .next_field()
                .await
                .map_err(|e| AppError::BadRequest(format!("Multipart field error: {}", e)))?
            {
                let name = field.name().unwrap_or("").to_string();
                if name == "attachments[]" || name == "attachments" {
                    let file_name = field.file_name().unwrap_or("attachment").to_string();
                    let mime = field
                        .content_type()
                        .unwrap_or("application/octet-stream")
                        .to_string();
                    let bytes = field
                        .bytes()
                        .await
                        .map_err(|e| AppError::BadRequest(format!("Failed reading file: {}", e)))?
                        .to_vec();
                    if !bytes.is_empty() {
                        attachments.push(NewAttachmentInput {
                            file_name,
                            content_type: mime,
                            bytes,
                        });
                    }
                } else {
                    let text = field.text().await.unwrap_or_default();
                    match name.as_str() {
                        "content" => content = Some(text),
                        "message_type" => msg_type_str = Some(text),
                        "private" => private = text == "true" || text == "1",
                        "content_type" => content_type_str = Some(text),
                        "echo_id" => echo_id = Some(text),
                        "content_attributes" => {
                            if let Ok(parsed) = serde_json::from_str::<Value>(&text) {
                                content_attributes = parsed;
                            }
                        }
                        _ => {}
                    }
                }
            }

            let mt = match msg_type_str.as_deref() {
                Some(s) => MessageType::from_str_or_int(s).ok_or_else(|| {
                    AppError::UnprocessableEntity(format!("Invalid message_type: {}", s))
                })?,
                None => MessageType::Outgoing,
            };
            let ct = match content_type_str.as_deref() {
                Some(s) => ContentType::from_str_opt(s).unwrap_or(ContentType::Text),
                None => ContentType::Text,
            };

            (
                content,
                mt,
                private,
                ct,
                content_attributes,
                echo_id,
                attachments,
            )
        } else {
            let Json(body) = Json::<CreateMessageJson>::from_request(req, &state)
                .await
                .map_err(|e| AppError::BadRequest(format!("Invalid JSON body: {}", e)))?;
            let mt = parse_message_type(body.message_type.as_ref())?;
            let ct = match body.content_type.as_deref() {
                Some(s) => ContentType::from_str_opt(s).unwrap_or(ContentType::Text),
                None => ContentType::Text,
            };
            (
                body.content,
                mt,
                body.private.unwrap_or(false),
                ct,
                body.content_attributes.unwrap_or_else(|| json!({})),
                body.echo_id,
                Vec::new(),
            )
        };

    let (sender_type, sender_id) = match message_type {
        MessageType::Incoming => (Some("Contact".to_string()), conv.contact_id.map(|id| id as i64)),
        _ => {
            if let Some(ref bot) = auth.bot {
                (Some("AgentBot".to_string()), Some(bot.id as i64))
            } else {
                (Some("User".to_string()), Some(auth.user.id as i64))
            }
        }
    };

    let view = create_message_internal(
        &state,
        CreateMessageParams {
            account_id,
            inbox_id: conv.inbox_id,
            conversation_id: conv.id,
            conversation_display_id: conv.display_id,
            content,
            message_type,
            private,
            content_type,
            content_attributes,
            echo_id,
            sender_type,
            sender_id,
            source_id: None,
            attachments,
        },
    )
    .await?;

    automation::evaluate_and_run(&state, account_id, "message_created", conv.id, Some(view.id))
        .await;

    Ok(Json(view))
}

#[derive(Debug, Deserialize)]
struct UpdateMessageStatusRequest {
    status: String,
    external_error: Option<String>,
}

async fn update_message_status(
    State(state): State<AppState>,
    auth: AuthUser,
    Path((account_id, display_id, id)): Path<(i32, i32, i32)>,
    Json(payload): Json<UpdateMessageStatusRequest>,
) -> AppResult<Json<MessageView>> {
    let au = ensure_account_member(&state.db, auth.user.id, account_id).await?;

    let conv =
        ensure_conversation_access(&state.db, account_id, display_id, auth.user.id, au.role)
            .await?;

    let channel_type: String =
        sqlx::query_scalar("SELECT channel_type FROM inboxes WHERE id = $1")
            .bind(conv.inbox_id)
            .fetch_one(&state.db)
            .await?;

    if channel_type != "Channel::Api" {
        return Err(AppError::Forbidden(
            "Message status update is only allowed for API inboxes".to_string(),
        ));
    }

    let status = MessageStatus::from_str_opt(&payload.status).ok_or_else(|| {
        AppError::UnprocessableEntity(format!("Invalid message status: {}", payload.status))
    })?;

    let existing = sqlx::query_as::<_, Message>(
        "SELECT * FROM messages WHERE id = $1 AND conversation_id = $2 AND account_id = $3",
    )
    .bind(id)
    .bind(conv.id)
    .bind(account_id)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| AppError::NotFound("Message not found".to_string()))?;

    let mut attrs = existing.content_attributes.clone();
    if let Some(err_msg) = payload.external_error {
        if let Some(obj) = attrs.as_object_mut() {
            obj.insert("external_error".to_string(), Value::String(err_msg));
        }
    }

    let updated = sqlx::query_as::<_, Message>(
        r#"
        UPDATE messages
        SET status = $1, content_attributes = $2, updated_at = NOW()
        WHERE id = $3
        RETURNING *
        "#,
    )
    .bind(status as i32)
    .bind(attrs)
    .bind(id)
    .fetch_one(&state.db)
    .await?;

    let view = build_message_view(&state.db, updated, Some(conv.display_id)).await?;
    let _ = state.tx.send(WsEvent::new(
        "message.updated",
        serde_json::to_value(&view).unwrap_or_default(),
    ));

    Ok(Json(view))
}

async fn delete_message(
    State(state): State<AppState>,
    auth: AuthUser,
    Path((account_id, display_id, id)): Path<(i32, i32, i32)>,
) -> AppResult<Json<MessageView>> {
    let au = ensure_account_member(&state.db, auth.user.id, account_id).await?;

    let conv =
        ensure_conversation_access(&state.db, account_id, display_id, auth.user.id, au.role)
            .await?;

    let _existing = sqlx::query_as::<_, Message>(
        "SELECT * FROM messages WHERE id = $1 AND conversation_id = $2 AND account_id = $3",
    )
    .bind(id)
    .bind(conv.id)
    .bind(account_id)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| AppError::NotFound("Message not found".to_string()))?;

    let mut tx = state.db.begin().await?;

    let storage_keys: Vec<Option<String>> = sqlx::query_scalar(
        "DELETE FROM attachments WHERE message_id = $1 RETURNING storage_key",
    )
    .bind(id)
    .fetch_all(&mut *tx)
    .await?;

    let updated = sqlx::query_as::<_, Message>(
        r#"
        UPDATE messages
        SET content = 'This message was deleted',
            content_type = 0,
            content_attributes = content_attributes || '{"deleted": true}'::jsonb,
            updated_at = NOW()
        WHERE id = $1
        RETURNING *
        "#,
    )
    .bind(id)
    .fetch_one(&mut *tx)
    .await?;

    tx.commit().await?;

    for key in storage_keys.into_iter().flatten() {
        if !key.contains("..") && !key.contains('/') {
            let path = std::path::Path::new(&state.config.upload_dir).join(&key);
            let _ = tokio::fs::remove_file(path).await;
        }
    }

    let view = build_message_view(&state.db, updated, Some(conv.display_id)).await?;
    let _ = state.tx.send(WsEvent::new(
        "message.updated",
        serde_json::to_value(&view).unwrap_or_default(),
    ));

    Ok(Json(view))
}

async fn serve_attachment(
    State(state): State<AppState>,
    Path((storage_key, _file_name)): Path<(String, String)>,
) -> AppResult<impl IntoResponse> {
    if storage_key.is_empty() || storage_key.contains("..") || storage_key.contains('/') {
        return Err(AppError::BadRequest("Invalid storage key".to_string()));
    }

    let att = sqlx::query_as::<_, Attachment>(
        "SELECT * FROM attachments WHERE storage_key = $1 LIMIT 1",
    )
    .bind(&storage_key)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| AppError::NotFound("Attachment not found".to_string()))?;

    let file_path = std::path::Path::new(&state.config.upload_dir).join(&storage_key);
    let bytes = tokio::fs::read(&file_path)
        .await
        .map_err(|_| AppError::NotFound("Attachment file not found".to_string()))?;

    let content_type = att
        .content_type
        .unwrap_or_else(|| "application/octet-stream".to_string());

    Ok((
        StatusCode::OK,
        [(header::CONTENT_TYPE, content_type)],
        bytes,
    ))
}
