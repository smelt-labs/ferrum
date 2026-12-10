use crate::api::auth::{ensure_account_access, ensure_account_admin, ensure_account_member, AuthUser};
use crate::api::labels::{get_entity_labels, sync_entity_labels};
use crate::api::messages::{build_message_view, create_message_internal, CreateMessageParams};
use crate::services::{automation, webhooks};
use crate::state::AppState;
use axum::{
    extract::{Path, Query, State},
    routing::{get, post},
    Json, Router,
};
use chrono::{DateTime, TimeZone, Utc};
use ferrum_core::{
    error::{AppError, AppResult},
    models::{
        contact::{Contact, ContactInbox},
        conversation::{
            Conversation, ConversationPriority, ConversationStatus, ConversationView,
        },
        message::{ContentType, Message, MessageType},
        team::Team,
        user::{User, UserRole},
    },
    ws::WsEvent,
};
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::{PgPool, Postgres, QueryBuilder};

pub fn router() -> Router<AppState> {
    Router::new()
        .route(
            "/api/v1/accounts/{account_id}/conversations",
            get(list_conversations).post(create_conversation),
        )
        .route(
            "/api/v1/accounts/{account_id}/conversations/meta",
            get(conversations_meta),
        )
        .route(
            "/api/v1/accounts/{account_id}/conversations/filter",
            post(filter_conversations),
        )
        .route(
            "/api/v1/accounts/{account_id}/conversations/{display_id}",
            get(get_conversation)
                .patch(update_conversation)
                .delete(delete_conversation),
        )
        .route(
            "/api/v1/accounts/{account_id}/conversations/{display_id}/toggle_status",
            post(toggle_status),
        )
        .route(
            "/api/v1/accounts/{account_id}/conversations/{display_id}/toggle_priority",
            post(toggle_priority),
        )
        .route(
            "/api/v1/accounts/{account_id}/conversations/{display_id}/assignments",
            post(assign_conversation),
        )
        .route(
            "/api/v1/accounts/{account_id}/conversations/{display_id}/labels",
            get(get_labels).post(update_labels),
        )
        .route(
            "/api/v1/accounts/{account_id}/conversations/{display_id}/custom_attributes",
            post(update_custom_attributes),
        )
        .route(
            "/api/v1/accounts/{account_id}/conversations/{display_id}/mute",
            post(mute_conversation),
        )
        .route(
            "/api/v1/accounts/{account_id}/conversations/{display_id}/unmute",
            post(unmute_conversation),
        )
        .route(
            "/api/v1/accounts/{account_id}/conversations/{display_id}/unread",
            post(unread_conversation),
        )
        .route(
            "/api/v1/accounts/{account_id}/conversations/{display_id}/update_last_seen",
            post(update_last_seen),
        )
        .route(
            "/api/v1/accounts/{account_id}/conversations/{display_id}/toggle_typing_status",
            post(toggle_typing_status),
        )
}

const CONVS_PER_PAGE: i64 = 25;

pub async fn build_conversation_view(
    db: &PgPool,
    conv: Conversation,
    include_all_messages: bool,
) -> AppResult<ConversationView> {
    let labels = get_entity_labels(db, "Conversation", conv.id as i64).await?;

    let msgs = if include_all_messages {
        sqlx::query_as::<_, Message>(
            "SELECT * FROM messages WHERE conversation_id = $1 ORDER BY created_at ASC, id ASC",
        )
        .bind(conv.id)
        .fetch_all(db)
        .await?
    } else {
        let mut last_msgs = sqlx::query_as::<_, Message>(
            "SELECT * FROM messages WHERE conversation_id = $1 ORDER BY created_at DESC, id DESC LIMIT 1",
        )
        .bind(conv.id)
        .fetch_all(db)
        .await?;
        last_msgs.reverse();
        last_msgs
    };

    let mut message_views = Vec::with_capacity(msgs.len());
    for m in msgs {
        message_views.push(build_message_view(db, m, Some(conv.display_id)).await?);
    }

    let sender = if let Some(cid) = conv.contact_id {
        sqlx::query_as::<_, Contact>("SELECT * FROM contacts WHERE id = $1")
            .bind(cid)
            .fetch_optional(db)
            .await?
            .map(|c| {
                json!({
                    "id": c.id,
                    "name": c.name,
                    "email": c.email,
                    "phone_number": c.phone_number,
                    "identifier": c.identifier,
                    "thumbnail": ""
                })
            })
    } else {
        None
    };

    let assignee = if let Some(aid) = conv.assignee_id {
        sqlx::query_as::<_, User>("SELECT * FROM users WHERE id = $1")
            .bind(aid)
            .fetch_optional(db)
            .await?
            .map(|u| {
                json!({
                    "id": u.id,
                    "name": u.name,
                    "available_name": u.display_name.unwrap_or_else(|| u.name.clone()),
                    "email": u.email,
                    "thumbnail": ""
                })
            })
    } else {
        None
    };

    let team = if let Some(tid) = conv.team_id {
        sqlx::query_as::<_, Team>("SELECT * FROM teams WHERE id = $1")
            .bind(tid)
            .fetch_optional(db)
            .await?
            .map(|t| {
                json!({
                    "id": t.id,
                    "name": t.name,
                    "description": t.description
                })
            })
    } else {
        None
    };

    let hmac_verified: bool = if let Some(ci_id) = conv.contact_inbox_id {
        sqlx::query_scalar("SELECT hmac_verified FROM contact_inboxes WHERE id = $1")
            .bind(ci_id)
            .fetch_optional(db)
            .await?
            .unwrap_or(false)
    } else {
        false
    };

    let unread_count: i64 = if let Some(seen_at) = conv.agent_last_seen_at {
        sqlx::query_scalar(
            "SELECT COUNT(*) FROM messages WHERE conversation_id = $1 AND message_type = 0 AND created_at > $2",
        )
        .bind(conv.id)
        .bind(seen_at)
        .fetch_one(db)
        .await?
    } else {
        sqlx::query_scalar(
            "SELECT COUNT(*) FROM messages WHERE conversation_id = $1 AND message_type = 0",
        )
        .bind(conv.id)
        .fetch_one(db)
        .await?
    };

    let priority_str = conv
        .priority
        .and_then(ConversationPriority::from_i32)
        .map(|p| p.as_str().to_string());

    Ok(ConversationView {
        id: conv.id,
        display_id: conv.display_id,
        account_id: conv.account_id,
        inbox_id: conv.inbox_id,
        status: ConversationStatus::from_i32(conv.status)
            .as_str()
            .to_string(),
        priority: priority_str,
        assignee_id: conv.assignee_id,
        team_id: conv.team_id,
        contact_id: conv.contact_id,
        contact_inbox_id: conv.contact_inbox_id,
        muted: conv.muted,
        snoozed_until: conv.snoozed_until.map(|t| t.timestamp()),
        labels,
        additional_attributes: conv.additional_attributes,
        custom_attributes: conv.custom_attributes,
        meta: json!({
            "sender": sender,
            "assignee": assignee,
            "team": team,
            "hmac_verified": hmac_verified
        }),
        messages: message_views,
        unread_count,
        last_activity_at: conv.last_activity_at.timestamp(),
        created_at: conv.created_at.timestamp(),
        updated_at: conv.updated_at.timestamp(),
        agent_last_seen_at: conv.agent_last_seen_at.map(|t| t.timestamp()),
        assignee_last_seen_at: conv.assignee_last_seen_at.map(|t| t.timestamp()),
        contact_last_seen_at: conv.contact_last_seen_at.map(|t| t.timestamp()),
        first_reply_created_at: conv.first_reply_created_at.map(|t| t.timestamp()),
        waiting_since: conv.waiting_since.map(|t| t.timestamp()),
        uuid: conv.uuid.to_string(),
    })
}

#[derive(Debug, Deserialize)]
struct ListConversationsQuery {
    status: Option<String>,
    assignee_type: Option<String>,
    inbox_id: Option<i32>,
    team_id: Option<i32>,
    labels: Option<String>,
    q: Option<String>,
    sort_by: Option<String>,
    page: Option<i64>,
    updated_within: Option<i64>,
}

fn push_base_filters<'a>(
    qb: &mut QueryBuilder<'a, Postgres>,
    account_id: i32,
    user_id: i32,
    is_admin: bool,
    status_filter: Option<i32>,
    query: &'a ListConversationsQuery,
) {
    qb.push(" WHERE c.account_id = ");
    qb.push_bind(account_id);

    if !is_admin {
        qb.push(" AND EXISTS (SELECT 1 FROM inbox_members im WHERE im.inbox_id = c.inbox_id AND im.user_id = ");
        qb.push_bind(user_id);
        qb.push(")");
    }

    if let Some(st) = status_filter {
        qb.push(" AND c.status = ");
        qb.push_bind(st);
    }

    if let Some(inbox_id) = query.inbox_id {
        qb.push(" AND c.inbox_id = ");
        qb.push_bind(inbox_id);
    }

    if let Some(team_id) = query.team_id {
        qb.push(" AND c.team_id = ");
        qb.push_bind(team_id);
    }

    if let Some(ref labels_csv) = query.labels {
        let label_list: Vec<String> = labels_csv
            .split(',')
            .map(|s| s.trim().to_lowercase())
            .filter(|s| !s.is_empty())
            .collect();
        if !label_list.is_empty() {
            qb.push(" AND EXISTS (SELECT 1 FROM taggings tg INNER JOIN tags t ON t.id = tg.tag_id WHERE tg.taggable_type = 'Conversation' AND tg.taggable_id = c.id AND tg.context = 'labels' AND t.name = ANY(");
            qb.push_bind(label_list);
            qb.push("))");
        }
    }

    if let Some(ref q) = query.q.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let pattern = format!("%{}%", q);
        qb.push(" AND (EXISTS (SELECT 1 FROM contacts ct WHERE ct.id = c.contact_id AND (ct.name ILIKE ");
        qb.push_bind(pattern.clone());
        qb.push(" OR ct.email ILIKE ");
        qb.push_bind(pattern.clone());
        qb.push(")) OR EXISTS (SELECT 1 FROM messages m WHERE m.conversation_id = c.id AND m.content ILIKE ");
        qb.push_bind(pattern);
        qb.push("))");
    }

    if let Some(secs) = query.updated_within {
        if secs > 0 {
            qb.push(" AND c.updated_at >= NOW() - make_interval(secs => ");
            qb.push_bind(secs as f64);
            qb.push(")");
        }
    }
}

fn parse_status_filter(status_opt: Option<&str>) -> AppResult<Option<i32>> {
    match status_opt.map(|s| s.trim().to_lowercase()).as_deref() {
        None | Some("") | Some("open") => Ok(Some(ConversationStatus::Open as i32)),
        Some("all") => Ok(None),
        Some(other) => {
            let st = ConversationStatus::from_str_opt(other).ok_or_else(|| {
                AppError::UnprocessableEntity(format!("Invalid status: {}", other))
            })?;
            Ok(Some(st as i32))
        }
    }
}

#[derive(sqlx::FromRow)]
struct MetaCounts {
    mine_count: i64,
    assigned_count: i64,
    unassigned_count: i64,
    all_count: i64,
}

async fn compute_meta(
    db: &PgPool,
    account_id: i32,
    user_id: i32,
    is_admin: bool,
    status_filter: Option<i32>,
    query: &ListConversationsQuery,
) -> AppResult<MetaCounts> {
    let mut qb: QueryBuilder<'_, Postgres> = QueryBuilder::new(
        "SELECT COUNT(*) FILTER (WHERE c.assignee_id = ",
    );
    qb.push_bind(user_id);
    qb.push(") AS mine_count, COUNT(*) FILTER (WHERE c.assignee_id IS NOT NULL) AS assigned_count, COUNT(*) FILTER (WHERE c.assignee_id IS NULL) AS unassigned_count, COUNT(*) AS all_count FROM conversations c");

    push_base_filters(&mut qb, account_id, user_id, is_admin, status_filter, query);
    let counts: MetaCounts = qb.build_query_as().fetch_one(db).await?;
    Ok(counts)
}

async fn list_conversations(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(account_id): Path<i32>,
    Query(query): Query<ListConversationsQuery>,
) -> AppResult<Json<Value>> {
    let au = ensure_account_member(&state.db, auth.user.id, account_id).await?;
    let is_admin = UserRole::from_i32(au.role) == UserRole::Administrator;
    let status_filter = parse_status_filter(query.status.as_deref())?;

    let counts = compute_meta(
        &state.db,
        account_id,
        auth.user.id,
        is_admin,
        status_filter,
        &query,
    )
    .await?;

    let mut qb: QueryBuilder<'_, Postgres> =
        QueryBuilder::new("SELECT c.* FROM conversations c");
    push_base_filters(&mut qb, account_id, auth.user.id, is_admin, status_filter, &query);

    match query
        .assignee_type
        .as_deref()
        .map(|s| s.trim().to_lowercase())
        .as_deref()
    {
        Some("me") => {
            qb.push(" AND c.assignee_id = ");
            qb.push_bind(auth.user.id);
        }
        Some("unassigned") => {
            qb.push(" AND c.assignee_id IS NULL");
        }
        Some("assigned") => {
            qb.push(" AND c.assignee_id IS NOT NULL");
        }
        _ => {}
    }

    let order_by = match query.sort_by.as_deref() {
        Some("last_activity_at_asc") => "c.last_activity_at ASC, c.display_id ASC",
        Some("created_at_desc") => "c.created_at DESC, c.display_id DESC",
        Some("created_at_asc") => "c.created_at ASC, c.display_id ASC",
        Some("priority_desc") => "c.priority DESC NULLS LAST, c.last_activity_at DESC",
        _ => "c.last_activity_at DESC, c.display_id DESC",
    };
    qb.push(" ORDER BY ");
    qb.push(order_by);

    if query.updated_within.is_none() {
        let page = query.page.unwrap_or(1).max(1);
        let offset = (page - 1) * CONVS_PER_PAGE;
        qb.push(" LIMIT ");
        qb.push_bind(CONVS_PER_PAGE);
        qb.push(" OFFSET ");
        qb.push_bind(offset);
    }

    let rows: Vec<Conversation> = qb.build_query_as().fetch_all(&state.db).await?;
    let mut payload = Vec::with_capacity(rows.len());
    for conv in rows {
        payload.push(build_conversation_view(&state.db, conv, false).await?);
    }

    Ok(Json(json!({
        "data": {
            "meta": {
                "mine_count": counts.mine_count,
                "assigned_count": counts.assigned_count,
                "unassigned_count": counts.unassigned_count,
                "all_count": counts.all_count
            },
            "payload": payload
        }
    })))
}

async fn conversations_meta(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(account_id): Path<i32>,
    Query(query): Query<ListConversationsQuery>,
) -> AppResult<Json<Value>> {
    let au = ensure_account_member(&state.db, auth.user.id, account_id).await?;
    let is_admin = UserRole::from_i32(au.role) == UserRole::Administrator;
    let status_filter = parse_status_filter(query.status.as_deref())?;

    let counts = compute_meta(
        &state.db,
        account_id,
        auth.user.id,
        is_admin,
        status_filter,
        &query,
    )
    .await?;

    Ok(Json(json!({
        "meta": {
            "mine_count": counts.mine_count,
            "assigned_count": counts.assigned_count,
            "unassigned_count": counts.unassigned_count,
            "all_count": counts.all_count
        }
    })))
}

#[derive(Debug, Deserialize)]
struct CreateConversationMessage {
    content: Option<String>,
}

#[derive(Debug, Deserialize)]
struct CreateConversationRequest {
    inbox_id: i32,
    contact_id: i32,
    source_id: Option<String>,
    assignee_id: Option<i32>,
    team_id: Option<i32>,
    status: Option<String>,
    priority: Option<String>,
    custom_attributes: Option<Value>,
    additional_attributes: Option<Value>,
    message: Option<CreateConversationMessage>,
}

async fn create_conversation(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(account_id): Path<i32>,
    Json(payload): Json<CreateConversationRequest>,
) -> AppResult<Json<ConversationView>> {
    ensure_account_access(&state.db, &auth, account_id).await?;

    let inbox_exists: Option<i32> =
        sqlx::query_scalar("SELECT id FROM inboxes WHERE id = $1 AND account_id = $2")
            .bind(payload.inbox_id)
            .bind(account_id)
            .fetch_optional(&state.db)
            .await?;
    if inbox_exists.is_none() {
        return Err(AppError::NotFound("Inbox not found".to_string()));
    }

    let contact_exists: Option<i32> =
        sqlx::query_scalar("SELECT id FROM contacts WHERE id = $1 AND account_id = $2")
            .bind(payload.contact_id)
            .bind(account_id)
            .fetch_optional(&state.db)
            .await?;
    if contact_exists.is_none() {
        return Err(AppError::NotFound("Contact not found".to_string()));
    }

    if let Some(assignee_id) = payload.assignee_id {
        let exists: Option<i64> = sqlx::query_scalar(
            "SELECT id FROM account_users WHERE account_id = $1 AND user_id = $2",
        )
        .bind(account_id)
        .bind(assignee_id)
        .fetch_optional(&state.db)
        .await?;
        if exists.is_none() {
            return Err(AppError::UnprocessableEntity(
                "Assignee does not belong to this account".to_string(),
            ));
        }
    }

    if let Some(team_id) = payload.team_id {
        let exists: Option<i32> =
            sqlx::query_scalar("SELECT id FROM teams WHERE id = $1 AND account_id = $2")
                .bind(team_id)
                .bind(account_id)
                .fetch_optional(&state.db)
                .await?;
        if exists.is_none() {
            return Err(AppError::UnprocessableEntity(
                "Team does not belong to this account".to_string(),
            ));
        }
    }

    let status = match payload.status.as_deref() {
        Some(s) => ConversationStatus::from_str_opt(s).ok_or_else(|| {
            AppError::UnprocessableEntity(format!("Invalid status: {}", s))
        })? as i32,
        None => ConversationStatus::Open as i32,
    };

    let priority = match payload.priority.as_deref() {
        Some(p) => Some(
            ConversationPriority::from_str_opt(p).ok_or_else(|| {
                AppError::UnprocessableEntity(format!("Invalid priority: {}", p))
            })? as i32,
        ),
        None => None,
    };

    let mut tx = state.db.begin().await?;

    let contact_inbox = if let Some(src_id) = payload
        .source_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        sqlx::query_as::<_, ContactInbox>(
            r#"
            INSERT INTO contact_inboxes (contact_id, inbox_id, source_id)
            VALUES ($1, $2, $3)
            ON CONFLICT (inbox_id, source_id) DO UPDATE SET updated_at = NOW()
            RETURNING *
            "#,
        )
        .bind(payload.contact_id)
        .bind(payload.inbox_id)
        .bind(src_id)
        .fetch_one(&mut *tx)
        .await?
    } else if let Some(existing) = sqlx::query_as::<_, ContactInbox>(
        "SELECT * FROM contact_inboxes WHERE contact_id = $1 AND inbox_id = $2 ORDER BY id ASC LIMIT 1",
    )
    .bind(payload.contact_id)
    .bind(payload.inbox_id)
    .fetch_optional(&mut *tx)
    .await?
    {
        existing
    } else {
        let gen_source = uuid::Uuid::new_v4().to_string();
        sqlx::query_as::<_, ContactInbox>(
            r#"
            INSERT INTO contact_inboxes (contact_id, inbox_id, source_id)
            VALUES ($1, $2, $3)
            RETURNING *
            "#,
        )
        .bind(payload.contact_id)
        .bind(payload.inbox_id)
        .bind(gen_source)
        .fetch_one(&mut *tx)
        .await?
    };

    let conv = sqlx::query_as::<_, Conversation>(
        r#"
        INSERT INTO conversations (
            account_id, inbox_id, contact_id, contact_inbox_id, status, priority,
            assignee_id, team_id, custom_attributes, additional_attributes, display_id
        )
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, 0)
        RETURNING *
        "#,
    )
    .bind(account_id)
    .bind(payload.inbox_id)
    .bind(payload.contact_id)
    .bind(contact_inbox.id)
    .bind(status)
    .bind(priority)
    .bind(payload.assignee_id)
    .bind(payload.team_id)
    .bind(payload.custom_attributes.unwrap_or_else(|| json!({})))
    .bind(payload.additional_attributes.unwrap_or_else(|| json!({})))
    .fetch_one(&mut *tx)
    .await?;

    tx.commit().await?;

    if let Some(msg) = payload.message {
        if let Some(content) = msg.content.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            create_message_internal(
                &state,
                CreateMessageParams {
                    account_id,
                    inbox_id: conv.inbox_id,
                    conversation_id: conv.id,
                    conversation_display_id: conv.display_id,
                    content: Some(content.to_string()),
                    message_type: MessageType::Outgoing,
                    private: false,
                    content_type: ContentType::Text,
                    content_attributes: json!({}),
                    echo_id: None,
                    sender_type: Some("User".to_string()),
                    sender_id: Some(auth.user.id as i64),
                    source_id: None,
                    attachments: Vec::new(),
                },
            )
            .await?;
        }
    }

    automation::evaluate_and_run(&state, account_id, "conversation_created", conv.id, None).await;

    let fresh = sqlx::query_as::<_, Conversation>("SELECT * FROM conversations WHERE id = $1")
        .bind(conv.id)
        .fetch_one(&state.db)
        .await?;
    let view = build_conversation_view(&state.db, fresh, true).await?;

    let _ = state.tx.send(WsEvent::new(
        "conversation.created",
        json!({ "account_id": account_id, "conversation": &view }),
    ));

    webhooks::dispatch_event(
        &state,
        account_id,
        Some(conv.inbox_id),
        "conversation_created",
        serde_json::to_value(&view).unwrap_or_default(),
    );

    Ok(Json(view))
}

#[derive(Debug, Deserialize)]
struct ConvFilterCondition {
    attribute_key: String,
    filter_operator: String,
    values: Option<Vec<Value>>,
    query_operator: Option<String>,
}

#[derive(Debug, Deserialize)]
struct FilterConversationsRequest {
    payload: Vec<ConvFilterCondition>,
    page: Option<i64>,
}

fn push_conv_filter<'a>(qb: &mut QueryBuilder<'a, Postgres>, cond: &'a ConvFilterCondition) {
    let key = cond.attribute_key.trim();
    let op = cond.filter_operator.trim().to_lowercase();
    let first_val = cond
        .values
        .as_ref()
        .and_then(|v| v.first())
        .map(|v| match v {
            Value::String(s) => s.clone(),
            other => other.to_string(),
        })
        .unwrap_or_default();

    match key {
        "status" => {
            if let Some(st) = ConversationStatus::from_str_opt(&first_val) {
                match op.as_str() {
                    "not_equal_to" => {
                        qb.push("c.status != ");
                        qb.push_bind(st as i32);
                    }
                    _ => {
                        qb.push("c.status = ");
                        qb.push_bind(st as i32);
                    }
                }
            } else {
                qb.push("TRUE");
            }
        }
        "priority" => {
            if let Some(pr) = ConversationPriority::from_str_opt(&first_val) {
                match op.as_str() {
                    "not_equal_to" => {
                        qb.push("c.priority IS DISTINCT FROM ");
                        qb.push_bind(pr as i32);
                    }
                    _ => {
                        qb.push("c.priority = ");
                        qb.push_bind(pr as i32);
                    }
                }
            } else {
                qb.push("TRUE");
            }
        }
        "inbox_id" | "assignee_id" | "team_id" => {
            if let Ok(id_val) = first_val.parse::<i32>() {
                match op.as_str() {
                    "not_equal_to" => {
                        qb.push(format!("c.{} IS DISTINCT FROM ", key));
                        qb.push_bind(id_val);
                    }
                    _ => {
                        qb.push(format!("c.{} = ", key));
                        qb.push_bind(id_val);
                    }
                }
            } else if op == "is_not_present" {
                qb.push(format!("c.{} IS NULL", key));
            } else if op == "is_present" {
                qb.push(format!("c.{} IS NOT NULL", key));
            } else {
                qb.push("TRUE");
            }
        }
        "labels" => {
            if !first_val.is_empty() {
                qb.push("EXISTS (SELECT 1 FROM taggings tg INNER JOIN tags t ON t.id = tg.tag_id WHERE tg.taggable_type = 'Conversation' AND tg.taggable_id = c.id AND tg.context = 'labels' AND LOWER(t.name) = LOWER(");
                qb.push_bind(first_val);
                qb.push("))");
            } else {
                qb.push("TRUE");
            }
        }
        _ => {
            // Custom attribute fallback
            match op.as_str() {
                "equal_to" => {
                    qb.push("LOWER(COALESCE(c.custom_attributes->>");
                    qb.push_bind(key.to_string());
                    qb.push(", '')) = LOWER(");
                    qb.push_bind(first_val);
                    qb.push(")");
                }
                "contains" => {
                    qb.push("COALESCE(c.custom_attributes->>");
                    qb.push_bind(key.to_string());
                    qb.push(", '') ILIKE ");
                    qb.push_bind(format!("%{}%", first_val));
                }
                _ => {
                    qb.push("TRUE");
                }
            }
        }
    }
}

async fn filter_conversations(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(account_id): Path<i32>,
    Json(body): Json<FilterConversationsRequest>,
) -> AppResult<Json<Value>> {
    let au = ensure_account_member(&state.db, auth.user.id, account_id).await?;
    let is_admin = UserRole::from_i32(au.role) == UserRole::Administrator;
    let page = body.page.unwrap_or(1).max(1);
    let offset = (page - 1) * CONVS_PER_PAGE;

    let mut count_qb: QueryBuilder<'_, Postgres> =
        QueryBuilder::new("SELECT COUNT(*) FROM conversations c WHERE c.account_id = ");
    count_qb.push_bind(account_id);

    let mut data_qb: QueryBuilder<'_, Postgres> =
        QueryBuilder::new("SELECT c.* FROM conversations c WHERE c.account_id = ");
    data_qb.push_bind(account_id);

    if !is_admin {
        count_qb.push(" AND EXISTS (SELECT 1 FROM inbox_members im WHERE im.inbox_id = c.inbox_id AND im.user_id = ");
        count_qb.push_bind(auth.user.id);
        count_qb.push(")");

        data_qb.push(" AND EXISTS (SELECT 1 FROM inbox_members im WHERE im.inbox_id = c.inbox_id AND im.user_id = ");
        data_qb.push_bind(auth.user.id);
        data_qb.push(")");
    }

    if !body.payload.is_empty() {
        count_qb.push(" AND (");
        data_qb.push(" AND (");

        for (i, cond) in body.payload.iter().enumerate() {
            if i > 0 {
                let joiner = match body.payload[i - 1]
                    .query_operator
                    .as_deref()
                    .map(|s| s.trim().to_uppercase())
                    .as_deref()
                {
                    Some("OR") => " OR ",
                    _ => " AND ",
                };
                count_qb.push(joiner);
                data_qb.push(joiner);
            }
            push_conv_filter(&mut count_qb, cond);
            push_conv_filter(&mut data_qb, cond);
        }

        count_qb.push(")");
        data_qb.push(")");
    }

    data_qb.push(" ORDER BY c.last_activity_at DESC, c.display_id DESC LIMIT ");
    data_qb.push_bind(CONVS_PER_PAGE);
    data_qb.push(" OFFSET ");
    data_qb.push_bind(offset);

    let total: i64 = count_qb.build_query_scalar().fetch_one(&state.db).await?;
    let rows: Vec<Conversation> = data_qb.build_query_as().fetch_all(&state.db).await?;
    let mut payload = Vec::with_capacity(rows.len());
    for conv in rows {
        payload.push(build_conversation_view(&state.db, conv, false).await?);
    }

    Ok(Json(json!({
        "meta": {
            "count": total,
            "current_page": page
        },
        "payload": payload
    })))
}

async fn find_conv_by_display_id(
    db: &PgPool,
    account_id: i32,
    display_id: i32,
) -> AppResult<Conversation> {
    sqlx::query_as::<_, Conversation>(
        "SELECT * FROM conversations WHERE account_id = $1 AND display_id = $2",
    )
    .bind(account_id)
    .bind(display_id)
    .fetch_optional(db)
    .await?
    .ok_or_else(|| AppError::NotFound("Conversation not found".to_string()))
}

pub async fn ensure_conversation_access(
    db: &PgPool,
    account_id: i32,
    display_id: i32,
    user_id: i32,
    role: i32,
) -> AppResult<Conversation> {
    let conv = find_conv_by_display_id(db, account_id, display_id).await?;
    if UserRole::from_i32(role) != UserRole::Administrator {
        let is_member: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM inbox_members WHERE inbox_id = $1 AND user_id = $2)",
        )
        .bind(conv.inbox_id)
        .bind(user_id)
        .fetch_one(db)
        .await?;
        if !is_member {
            return Err(AppError::Forbidden(
                "You do not have access to this inbox".to_string(),
            ));
        }
    }
    Ok(conv)
}

async fn get_conversation(
    State(state): State<AppState>,
    auth: AuthUser,
    Path((account_id, display_id)): Path<(i32, i32)>,
) -> AppResult<Json<ConversationView>> {
    let role = ensure_account_access(&state.db, &auth, account_id).await?;
    let conv =
        ensure_conversation_access(&state.db, account_id, display_id, auth.user.id, role)
            .await?;
    let view = build_conversation_view(&state.db, conv, true).await?;
    Ok(Json(view))
}

#[derive(Debug, Deserialize)]
struct UpdateConversationRequest {
    priority: Option<String>,
    snoozed_until: Option<Value>,
    custom_attributes: Option<Value>,
    additional_attributes: Option<Value>,
}

fn parse_snoozed_until(v: &Value) -> Option<DateTime<Utc>> {
    match v {
        Value::Number(n) => n.as_i64().and_then(|secs| Utc.timestamp_opt(secs, 0).single()),
        Value::String(s) => DateTime::parse_from_rfc3339(s)
            .map(|dt| dt.with_timezone(&Utc))
            .ok()
            .or_else(|| {
                s.parse::<i64>()
                    .ok()
                    .and_then(|secs| Utc.timestamp_opt(secs, 0).single())
            }),
        _ => None,
    }
}

async fn update_conversation(
    State(state): State<AppState>,
    auth: AuthUser,
    Path((account_id, display_id)): Path<(i32, i32)>,
    Json(payload): Json<UpdateConversationRequest>,
) -> AppResult<Json<ConversationView>> {
    let role = ensure_account_access(&state.db, &auth, account_id).await?;
    let existing =
        ensure_conversation_access(&state.db, account_id, display_id, auth.user.id, role)
            .await?;

    let new_priority = match payload.priority.as_deref() {
        Some(p) => Some(
            ConversationPriority::from_str_opt(p).ok_or_else(|| {
                AppError::UnprocessableEntity(format!("Invalid priority: {}", p))
            })? as i32,
        ),
        None => existing.priority,
    };

    let new_snoozed = payload
        .snoozed_until
        .as_ref()
        .and_then(parse_snoozed_until)
        .or(existing.snoozed_until);

    let updated = sqlx::query_as::<_, Conversation>(
        r#"
        UPDATE conversations
        SET priority = $1,
            snoozed_until = $2,
            custom_attributes = $3,
            additional_attributes = $4,
            updated_at = NOW()
        WHERE id = $5
        RETURNING *
        "#,
    )
    .bind(new_priority)
    .bind(new_snoozed)
    .bind(payload.custom_attributes.unwrap_or(existing.custom_attributes))
    .bind(
        payload
            .additional_attributes
            .unwrap_or(existing.additional_attributes),
    )
    .bind(existing.id)
    .fetch_one(&state.db)
    .await?;

    automation::evaluate_and_run(&state, account_id, "conversation_updated", updated.id, None)
        .await;

    let fresh = sqlx::query_as::<_, Conversation>("SELECT * FROM conversations WHERE id = $1")
        .bind(updated.id)
        .fetch_one(&state.db)
        .await?;
    let view = build_conversation_view(&state.db, fresh, true).await?;
    let _ = state.tx.send(WsEvent::new(
        "conversation.updated",
        json!({ "account_id": account_id, "conversation": &view }),
    ));
    webhooks::dispatch_event(
        &state,
        account_id,
        Some(existing.inbox_id),
        "conversation_updated",
        serde_json::to_value(&view).unwrap_or_default(),
    );

    Ok(Json(view))
}

async fn delete_conversation(
    State(state): State<AppState>,
    auth: AuthUser,
    Path((account_id, display_id)): Path<(i32, i32)>,
) -> AppResult<Json<Value>> {
    ensure_account_admin(&state.db, auth.user.id, account_id).await?;

    let affected = sqlx::query(
        "DELETE FROM conversations WHERE account_id = $1 AND display_id = $2",
    )
    .bind(account_id)
    .bind(display_id)
    .execute(&state.db)
    .await?
    .rows_affected();

    if affected == 0 {
        return Err(AppError::NotFound("Conversation not found".to_string()));
    }

    Ok(Json(json!({ "ok": true })))
}

#[derive(Debug, Deserialize)]
struct ToggleStatusRequest {
    status: String,
    snoozed_until: Option<Value>,
}

async fn toggle_status(
    State(state): State<AppState>,
    auth: AuthUser,
    Path((account_id, display_id)): Path<(i32, i32)>,
    Json(payload): Json<ToggleStatusRequest>,
) -> AppResult<Json<Value>> {
    let role = ensure_account_access(&state.db, &auth, account_id).await?;
    let conv =
        ensure_conversation_access(&state.db, account_id, display_id, auth.user.id, role)
            .await?;

    let status = ConversationStatus::from_str_opt(&payload.status).ok_or_else(|| {
        AppError::UnprocessableEntity(format!("Invalid status: {}", payload.status))
    })?;

    let snoozed_until = if status == ConversationStatus::Snoozed {
        payload.snoozed_until.as_ref().and_then(parse_snoozed_until)
    } else {
        None
    };

    let updated = sqlx::query_as::<_, Conversation>(
        r#"
        UPDATE conversations
        SET status = $1,
            snoozed_until = $2,
            status_changed_at = NOW(),
            updated_at = NOW()
        WHERE id = $3
        RETURNING *
        "#,
    )
    .bind(status as i32)
    .bind(snoozed_until)
    .bind(conv.id)
    .fetch_one(&state.db)
    .await?;

    if status == ConversationStatus::Resolved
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
        .bind(account_id)
        .bind(conv.inbox_id)
        .bind(conv.assignee_id)
        .bind(conv.id)
        .bind(conv.created_at)
        .execute(&state.db)
        .await?;

        automation::evaluate_and_run(&state, account_id, "conversation_resolved", conv.id, None)
            .await;
    } else if status == ConversationStatus::Open
        && conv.status != ConversationStatus::Open as i32
    {
        automation::evaluate_and_run(&state, account_id, "conversation_opened", conv.id, None)
            .await;
    }

    let status_str = status.as_str();
    let _ = state.tx.send(WsEvent::new(
        "conversation.status_changed",
        json!({
            "account_id": account_id,
            "id": conv.id,
            "display_id": conv.display_id,
            "status": status_str
        }),
    ));

    if let Ok(view) = build_conversation_view(&state.db, updated, false).await {
        let v_json = serde_json::to_value(&view).unwrap_or_default();
        webhooks::dispatch_event(
            &state,
            account_id,
            Some(conv.inbox_id),
            "conversation_status_changed",
            v_json.clone(),
        );
        if status == ConversationStatus::Resolved {
            webhooks::dispatch_event(
                &state,
                account_id,
                Some(conv.inbox_id),
                "conversation_resolved",
                v_json,
            );
        }
    }

    Ok(Json(json!({
        "meta": {},
        "payload": {
            "success": true,
            "current_status": status_str,
            "conversation_id": conv.display_id
        }
    })))
}

#[derive(Debug, Deserialize)]
struct TogglePriorityRequest {
    priority: Option<String>,
}

async fn toggle_priority(
    State(state): State<AppState>,
    auth: AuthUser,
    Path((account_id, display_id)): Path<(i32, i32)>,
    Json(payload): Json<TogglePriorityRequest>,
) -> AppResult<Json<Value>> {
    let role = ensure_account_access(&state.db, &auth, account_id).await?;
    let conv =
        ensure_conversation_access(&state.db, account_id, display_id, auth.user.id, role)
            .await?;

    let priority_val = match payload.priority.as_deref() {
        Some(p) if !p.trim().is_empty() => Some(
            ConversationPriority::from_str_opt(p).ok_or_else(|| {
                AppError::UnprocessableEntity(format!("Invalid priority: {}", p))
            })? as i32,
        ),
        _ => None,
    };

    let updated = sqlx::query_as::<_, Conversation>(
        "UPDATE conversations SET priority = $1, updated_at = NOW() WHERE id = $2 RETURNING *",
    )
    .bind(priority_val)
    .bind(conv.id)
    .fetch_one(&state.db)
    .await?;

    let view = build_conversation_view(&state.db, updated, false).await?;
    let _ = state.tx.send(WsEvent::new(
        "conversation.updated",
        json!({ "account_id": account_id, "conversation": &view }),
    ));
    webhooks::dispatch_event(
        &state,
        account_id,
        Some(conv.inbox_id),
        "conversation_updated",
        serde_json::to_value(&view).unwrap_or_default(),
    );

    Ok(Json(json!({ "payload": view })))
}

async fn assign_conversation(
    State(state): State<AppState>,
    auth: AuthUser,
    Path((account_id, display_id)): Path<(i32, i32)>,
    Json(body): Json<Value>,
) -> AppResult<Json<Value>> {
    let role = ensure_account_access(&state.db, &auth, account_id).await?;
    let conv =
        ensure_conversation_access(&state.db, account_id, display_id, auth.user.id, role)
            .await?;

    let mut new_assignee = conv.assignee_id;
    let mut new_team = conv.team_id;
    let mut assignee_changed = false;
    let mut team_changed = false;

    if let Some(val) = body.get("assignee_id") {
        assignee_changed = true;
        new_assignee = match val {
            Value::Null => None,
            Value::Number(n) => {
                let uid = n.as_i64().ok_or_else(|| {
                    AppError::UnprocessableEntity("Invalid assignee_id".to_string())
                })? as i32;
                let exists: Option<i64> = sqlx::query_scalar(
                    "SELECT id FROM account_users WHERE account_id = $1 AND user_id = $2",
                )
                .bind(account_id)
                .bind(uid)
                .fetch_optional(&state.db)
                .await?;
                if exists.is_none() {
                    return Err(AppError::UnprocessableEntity(
                        "Assignee does not belong to this account".to_string(),
                    ));
                }
                Some(uid)
            }
            _ => {
                return Err(AppError::UnprocessableEntity(
                    "Invalid assignee_id".to_string(),
                ));
            }
        };
    }

    if let Some(val) = body.get("team_id") {
        team_changed = true;
        new_team = match val {
            Value::Null => None,
            Value::Number(n) => {
                let tid = n.as_i64().ok_or_else(|| {
                    AppError::UnprocessableEntity("Invalid team_id".to_string())
                })? as i32;
                let exists: Option<i32> =
                    sqlx::query_scalar("SELECT id FROM teams WHERE id = $1 AND account_id = $2")
                        .bind(tid)
                        .bind(account_id)
                        .fetch_optional(&state.db)
                        .await?;
                if exists.is_none() {
                    return Err(AppError::UnprocessableEntity(
                        "Team does not belong to this account".to_string(),
                    ));
                }
                Some(tid)
            }
            _ => {
                return Err(AppError::UnprocessableEntity(
                    "Invalid team_id".to_string(),
                ));
            }
        };
    }

    let updated = sqlx::query_as::<_, Conversation>(
        "UPDATE conversations SET assignee_id = $1, team_id = $2, updated_at = NOW() WHERE id = $3 RETURNING *",
    )
    .bind(new_assignee)
    .bind(new_team)
    .bind(conv.id)
    .fetch_one(&state.db)
    .await?;

    automation::evaluate_and_run(&state, account_id, "conversation_updated", conv.id, None)
        .await;

    let fresh = sqlx::query_as::<_, Conversation>("SELECT * FROM conversations WHERE id = $1")
        .bind(updated.id)
        .fetch_one(&state.db)
        .await?;
    let view = build_conversation_view(&state.db, fresh, false).await?;

    if assignee_changed {
        let _ = state.tx.send(WsEvent::new(
            "assignee.changed",
            json!({ "account_id": account_id, "conversation": &view }),
        ));
    }
    if team_changed {
        let _ = state.tx.send(WsEvent::new(
            "team.changed",
            json!({ "account_id": account_id, "conversation": &view }),
        ));
    }
    if assignee_changed || team_changed {
        webhooks::dispatch_event(
            &state,
            account_id,
            Some(conv.inbox_id),
            "conversation_updated",
            serde_json::to_value(&view).unwrap_or_default(),
        );
    }

    Ok(Json(json!(view)))
}

async fn get_labels(
    State(state): State<AppState>,
    auth: AuthUser,
    Path((account_id, display_id)): Path<(i32, i32)>,
) -> AppResult<Json<Value>> {
    let role = ensure_account_access(&state.db, &auth, account_id).await?;
    let conv =
        ensure_conversation_access(&state.db, account_id, display_id, auth.user.id, role)
            .await?;
    let labels = get_entity_labels(&state.db, "Conversation", conv.id as i64).await?;
    Ok(Json(json!({ "payload": labels })))
}

#[derive(Debug, Deserialize)]
struct LabelsRequest {
    labels: Vec<String>,
}

async fn update_labels(
    State(state): State<AppState>,
    auth: AuthUser,
    Path((account_id, display_id)): Path<(i32, i32)>,
    Json(payload): Json<LabelsRequest>,
) -> AppResult<Json<Value>> {
    let role = ensure_account_access(&state.db, &auth, account_id).await?;
    let conv =
        ensure_conversation_access(&state.db, account_id, display_id, auth.user.id, role)
            .await?;
    let labels =
        sync_entity_labels(&state.db, "Conversation", conv.id as i64, &payload.labels).await?;

    let _ = state.tx.send(WsEvent::new(
        "conversation.updated",
        json!({ "account_id": account_id, "display_id": conv.display_id, "labels": &labels }),
    ));

    automation::evaluate_and_run(&state, account_id, "conversation_updated", conv.id, None)
        .await;

    Ok(Json(json!({ "payload": labels })))
}

#[derive(Debug, Deserialize)]
struct CustomAttributesRequest {
    custom_attributes: Value,
}

async fn update_custom_attributes(
    State(state): State<AppState>,
    auth: AuthUser,
    Path((account_id, display_id)): Path<(i32, i32)>,
    Json(payload): Json<CustomAttributesRequest>,
) -> AppResult<Json<Value>> {
    let role = ensure_account_access(&state.db, &auth, account_id).await?;
    let conv =
        ensure_conversation_access(&state.db, account_id, display_id, auth.user.id, role)
            .await?;

    let updated = sqlx::query_as::<_, Conversation>(
        "UPDATE conversations SET custom_attributes = $1, updated_at = NOW() WHERE id = $2 RETURNING *",
    )
    .bind(payload.custom_attributes)
    .bind(conv.id)
    .fetch_one(&state.db)
    .await?;

    let view = build_conversation_view(&state.db, updated, false).await?;
    Ok(Json(json!({ "custom_attributes": view.custom_attributes })))
}

async fn mute_conversation(
    State(state): State<AppState>,
    auth: AuthUser,
    Path((account_id, display_id)): Path<(i32, i32)>,
) -> AppResult<Json<Value>> {
    let au = ensure_account_member(&state.db, auth.user.id, account_id).await?;
    let conv =
        ensure_conversation_access(&state.db, account_id, display_id, auth.user.id, au.role)
            .await?;

    sqlx::query("UPDATE conversations SET muted = TRUE, updated_at = NOW() WHERE id = $1")
        .bind(conv.id)
        .execute(&state.db)
        .await?;

    Ok(Json(json!({ "ok": true, "muted": true })))
}

async fn unmute_conversation(
    State(state): State<AppState>,
    auth: AuthUser,
    Path((account_id, display_id)): Path<(i32, i32)>,
) -> AppResult<Json<Value>> {
    let au = ensure_account_member(&state.db, auth.user.id, account_id).await?;
    let conv =
        ensure_conversation_access(&state.db, account_id, display_id, auth.user.id, au.role)
            .await?;

    sqlx::query("UPDATE conversations SET muted = FALSE, updated_at = NOW() WHERE id = $1")
        .bind(conv.id)
        .execute(&state.db)
        .await?;

    Ok(Json(json!({ "ok": true, "muted": false })))
}

async fn unread_conversation(
    State(state): State<AppState>,
    auth: AuthUser,
    Path((account_id, display_id)): Path<(i32, i32)>,
) -> AppResult<Json<Value>> {
    let au = ensure_account_member(&state.db, auth.user.id, account_id).await?;
    let conv =
        ensure_conversation_access(&state.db, account_id, display_id, auth.user.id, au.role)
            .await?;

    sqlx::query(
        "UPDATE conversations SET agent_last_seen_at = NULL, assignee_last_seen_at = NULL, updated_at = NOW() WHERE id = $1",
    )
    .bind(conv.id)
    .execute(&state.db)
    .await?;

    Ok(Json(json!({ "ok": true })))
}

async fn update_last_seen(
    State(state): State<AppState>,
    auth: AuthUser,
    Path((account_id, display_id)): Path<(i32, i32)>,
) -> AppResult<Json<Value>> {
    let au = ensure_account_member(&state.db, auth.user.id, account_id).await?;
    let conv =
        ensure_conversation_access(&state.db, account_id, display_id, auth.user.id, au.role)
            .await?;

    if conv.assignee_id == Some(auth.user.id) {
        sqlx::query(
            "UPDATE conversations SET agent_last_seen_at = NOW(), assignee_last_seen_at = NOW(), updated_at = NOW() WHERE id = $1",
        )
        .bind(conv.id)
        .execute(&state.db)
        .await?;
    } else {
        sqlx::query(
            "UPDATE conversations SET agent_last_seen_at = NOW(), updated_at = NOW() WHERE id = $1",
        )
        .bind(conv.id)
        .execute(&state.db)
        .await?;
    }

    let _ = state.tx.send(WsEvent::new(
        "conversation.read",
        json!({ "account_id": account_id, "display_id": conv.display_id }),
    ));

    Ok(Json(json!({ "ok": true })))
}

#[derive(Debug, Deserialize)]
struct ToggleTypingRequest {
    typing_status: String,
    is_private: Option<bool>,
}

async fn toggle_typing_status(
    State(state): State<AppState>,
    auth: AuthUser,
    Path((account_id, display_id)): Path<(i32, i32)>,
    Json(payload): Json<ToggleTypingRequest>,
) -> AppResult<Json<Value>> {
    let role = ensure_account_access(&state.db, &auth, account_id).await?;
    let conv =
        ensure_conversation_access(&state.db, account_id, display_id, auth.user.id, role)
            .await?;

    let event_name = if payload.typing_status.trim().eq_ignore_ascii_case("on") {
        "conversation.typing_on"
    } else {
        "conversation.typing_off"
    };

    let _ = state.tx.send(WsEvent::new(
        event_name,
        json!({
            "account_id": account_id,
            "conversation": { "id": conv.id, "display_id": conv.display_id },
            "user": { "id": auth.user.id, "name": auth.user.name, "type": "user" },
            "is_private": payload.is_private.unwrap_or(false)
        }),
    ));

    Ok(Json(json!({ "ok": true })))
}
