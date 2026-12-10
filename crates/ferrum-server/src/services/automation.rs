use crate::api::conversations::build_conversation_view;
use crate::api::messages::{create_message_internal, CreateMessageParams};
use crate::services::webhooks;
use crate::state::AppState;
use chrono::Utc;
use ferrum_core::{
    error::{AppError, AppResult},
    models::{
        automation_rule::{
            AutomationAction, AutomationCondition, AutomationRule, ALLOWED_ACTION_NAMES,
            ALLOWED_CONDITION_ATTRIBUTES, ALLOWED_FILTER_OPERATORS,
        },
        contact::Contact,
        conversation::{Conversation, ConversationPriority, ConversationStatus},
        message::{ContentType, Message, MessageType},
    },
    ws::WsEvent,
};
use serde_json::{json, Value};

pub fn validate_conditions(conditions: &[AutomationCondition]) -> AppResult<()> {
    if conditions.is_empty() {
        return Err(AppError::UnprocessableEntity(
            "conditions must be a non-empty array".to_string(),
        ));
    }
    for c in conditions {
        let valid_attr = ALLOWED_CONDITION_ATTRIBUTES.contains(&c.attribute_key.as_str())
            || c.attribute_key.starts_with("custom_attributes.");
        if !valid_attr {
            return Err(AppError::UnprocessableEntity(format!(
                "Unsupported condition attribute_key: {}",
                c.attribute_key
            )));
        }
        if !ALLOWED_FILTER_OPERATORS.contains(&c.filter_operator.as_str()) {
            return Err(AppError::UnprocessableEntity(format!(
                "Unsupported condition filter_operator: {}",
                c.filter_operator
            )));
        }
    }
    Ok(())
}

pub fn validate_actions(actions: &[AutomationAction]) -> AppResult<()> {
    if actions.is_empty() {
        return Err(AppError::UnprocessableEntity(
            "actions must be a non-empty array".to_string(),
        ));
    }
    for a in actions {
        if !ALLOWED_ACTION_NAMES.contains(&a.action_name.as_str()) {
            return Err(AppError::UnprocessableEntity(format!(
                "Unsupported action_name: {}",
                a.action_name
            )));
        }
    }
    Ok(())
}

fn value_to_comparable_string(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        Value::Bool(b) => b.to_string(),
        _ => String::new(),
    }
}

fn normalize_status_str(s: &str) -> String {
    match s.trim().to_ascii_lowercase().as_str() {
        "0" | "open" => "open".to_string(),
        "1" | "resolved" => "resolved".to_string(),
        "2" | "pending" => "pending".to_string(),
        "3" | "snoozed" => "snoozed".to_string(),
        other => other.to_string(),
    }
}

fn normalize_priority_str(s: &str) -> String {
    match s.trim().to_ascii_lowercase().as_str() {
        "0" | "low" => "low".to_string(),
        "1" | "medium" => "medium".to_string(),
        "2" | "high" => "high".to_string(),
        "3" | "urgent" => "urgent".to_string(),
        other => other.to_string(),
    }
}

fn normalize_message_type_str(s: &str) -> String {
    match s.trim().to_ascii_lowercase().as_str() {
        "0" | "incoming" => "incoming".to_string(),
        "1" | "outgoing" => "outgoing".to_string(),
        "2" | "activity" => "activity".to_string(),
        "3" | "template" => "template".to_string(),
        other => other.to_string(),
    }
}

fn extract_attribute_values(
    attr_key: &str,
    conv: &Conversation,
    contact: Option<&Contact>,
    labels: &[String],
    msg: Option<&Message>,
) -> Vec<String> {
    if let Some(custom_key) = attr_key.strip_prefix("custom_attributes.") {
        if let Some(val) = conv.custom_attributes.get(custom_key) {
            let s = value_to_comparable_string(val);
            if !s.is_empty() {
                return vec![s];
            }
        }
        if let Some(c) = contact {
            if let Some(val) = c.custom_attributes.get(custom_key) {
                let s = value_to_comparable_string(val);
                if !s.is_empty() {
                    return vec![s];
                }
            }
        }
        return vec![];
    }

    match attr_key {
        "status" => vec![ConversationStatus::from_i32(conv.status).as_str().to_string()],
        "inbox_id" => vec![conv.inbox_id.to_string()],
        "assignee_id" => conv.assignee_id.map(|id| vec![id.to_string()]).unwrap_or_default(),
        "team_id" => conv.team_id.map(|id| vec![id.to_string()]).unwrap_or_default(),
        "priority" => conv
            .priority
            .and_then(ConversationPriority::from_i32)
            .map(|p| vec![p.as_str().to_string()])
            .unwrap_or_default(),
        "campaign_id" => conv.campaign_id.map(|id| vec![id.to_string()]).unwrap_or_default(),
        "labels" => labels.to_vec(),
        "content" => msg
            .and_then(|m| m.content.as_ref())
            .map(|c| vec![c.clone()])
            .unwrap_or_default(),
        "message_type" => msg
            .map(|m| {
                let s = match m.message_type {
                    1 => "outgoing",
                    2 => "activity",
                    3 => "template",
                    _ => "incoming",
                };
                vec![s.to_string()]
            })
            .unwrap_or_default(),
        "email" => contact
            .and_then(|c| c.email.as_ref())
            .map(|e| vec![e.clone()])
            .unwrap_or_default(),
        "phone_number" => contact
            .and_then(|c| c.phone_number.as_ref())
            .map(|p| vec![p.clone()])
            .unwrap_or_default(),
        "name" => contact
            .map(|c| vec![c.name.clone()])
            .unwrap_or_default(),
        "country_code" => contact
            .and_then(|c| c.country_code.as_ref())
            .map(|cc| vec![cc.clone()])
            .unwrap_or_default(),
        "city" => contact
            .and_then(|c| c.additional_attributes.get("city"))
            .map(value_to_comparable_string)
            .filter(|s| !s.is_empty())
            .map(|s| vec![s])
            .unwrap_or_default(),
        "browser_language" => conv
            .additional_attributes
            .get("browser_language")
            .map(value_to_comparable_string)
            .filter(|s| !s.is_empty())
            .map(|s| vec![s])
            .unwrap_or_default(),
        "referer" => conv
            .additional_attributes
            .get("referer")
            .map(value_to_comparable_string)
            .filter(|s| !s.is_empty())
            .map(|s| vec![s])
            .unwrap_or_default(),
        "conversation_language" => conv
            .additional_attributes
            .get("conversation_language")
            .map(value_to_comparable_string)
            .filter(|s| !s.is_empty())
            .map(|s| vec![s])
            .unwrap_or_default(),
        _ => vec![],
    }
}

fn evaluate_single_condition(
    cond: &AutomationCondition,
    conv: &Conversation,
    contact: Option<&Contact>,
    labels: &[String],
    msg: Option<&Message>,
) -> bool {
    let actuals = extract_attribute_values(&cond.attribute_key, conv, contact, labels, msg);
    let expected: Vec<String> = cond
        .values
        .iter()
        .map(|v| {
            let s = value_to_comparable_string(v);
            match cond.attribute_key.as_str() {
                "status" => normalize_status_str(&s),
                "priority" => normalize_priority_str(&s),
                "message_type" => normalize_message_type_str(&s),
                _ => s,
            }
        })
        .filter(|s| !s.is_empty())
        .collect();

    match cond.filter_operator.as_str() {
        "is_present" => !actuals.is_empty() && actuals.iter().any(|a| !a.is_empty()),
        "is_not_present" => actuals.is_empty() || actuals.iter().all(|a| a.is_empty()),
        "equal_to" => actuals
            .iter()
            .any(|a| expected.iter().any(|e| a.eq_ignore_ascii_case(e))),
        "not_equal_to" => !actuals
            .iter()
            .any(|a| expected.iter().any(|e| a.eq_ignore_ascii_case(e))),
        "contains" => actuals.iter().any(|a| {
            let al = a.to_ascii_lowercase();
            expected.iter().any(|e| al.contains(&e.to_ascii_lowercase()))
        }),
        "does_not_contain" => !actuals.iter().any(|a| {
            let al = a.to_ascii_lowercase();
            expected.iter().any(|e| al.contains(&e.to_ascii_lowercase()))
        }),
        "starts_with" => actuals.iter().any(|a| {
            let al = a.to_ascii_lowercase();
            expected
                .iter()
                .any(|e| al.starts_with(&e.to_ascii_lowercase()))
        }),
        _ => false,
    }
}

fn evaluate_conditions(
    conditions: &[AutomationCondition],
    conv: &Conversation,
    contact: Option<&Contact>,
    labels: &[String],
    msg: Option<&Message>,
) -> bool {
    if conditions.is_empty() {
        return false;
    }
    let mut result = evaluate_single_condition(&conditions[0], conv, contact, labels, msg);
    for i in 1..conditions.len() {
        let op = conditions[i - 1]
            .query_operator
            .as_deref()
            .unwrap_or("and")
            .to_ascii_lowercase();
        let next = evaluate_single_condition(&conditions[i], conv, contact, labels, msg);
        if op == "or" {
            result = result || next;
        } else {
            result = result && next;
        }
    }
    result
}

pub async fn evaluate_and_run(
    state: &AppState,
    account_id: i32,
    event_name: &str,
    conversation_id: i32,
    message_id: Option<i32>,
) {
    let rules = match sqlx::query_as::<_, AutomationRule>(
        "SELECT * FROM automation_rules WHERE account_id = $1 AND event_name = $2 AND active = TRUE ORDER BY id ASC",
    )
    .bind(account_id)
    .bind(event_name)
    .fetch_all(&state.db)
    .await
    {
        Ok(r) => r,
        Err(e) => {
            tracing::warn!("Failed to load automation_rules: {}", e);
            return;
        }
    };

    if rules.is_empty() {
        return;
    }

    let Ok(Some(conv)) = sqlx::query_as::<_, Conversation>(
        "SELECT * FROM conversations WHERE id = $1 AND account_id = $2",
    )
    .bind(conversation_id)
    .bind(account_id)
    .fetch_optional(&state.db)
    .await
    else {
        return;
    };

    let contact = if let Some(cid) = conv.contact_id {
        sqlx::query_as::<_, Contact>("SELECT * FROM contacts WHERE id = $1")
            .bind(cid)
            .fetch_optional(&state.db)
            .await
            .ok()
            .flatten()
    } else {
        None
    };

    let labels: Vec<String> = sqlx::query_scalar(
        r#"
        SELECT t.name FROM tags t
        INNER JOIN taggings tg ON tg.tag_id = t.id
        WHERE tg.taggable_type = 'Conversation' AND tg.taggable_id = $1 AND tg.context = 'labels'
        "#,
    )
    .bind(conv.id as i64)
    .fetch_all(&state.db)
    .await
    .unwrap_or_default();

    let msg = if let Some(mid) = message_id {
        sqlx::query_as::<_, Message>("SELECT * FROM messages WHERE id = $1")
            .bind(mid)
            .fetch_optional(&state.db)
            .await
            .ok()
            .flatten()
    } else {
        None
    };

    for rule in rules {
        let conditions: Vec<AutomationCondition> =
            serde_json::from_value(rule.conditions.clone()).unwrap_or_default();
        let actions: Vec<AutomationAction> =
            serde_json::from_value(rule.actions.clone()).unwrap_or_default();

        if !evaluate_conditions(&conditions, &conv, contact.as_ref(), &labels, msg.as_ref()) {
            continue;
        }

        if let Some(delay_mins) = rule.execution_delay {
            let execute_at = Utc::now() + chrono::Duration::minutes(delay_mins as i64);
            let _ = sqlx::query(
                "INSERT INTO automation_rule_pending_executions (automation_rule_id, conversation_id, execute_at) VALUES ($1, $2, $3)",
            )
            .bind(rule.id)
            .bind(conv.id)
            .bind(execute_at)
            .execute(&state.db)
            .await;
        } else {
            if let Err(e) = execute_actions(state, account_id, &conv, &actions, None).await {
                tracing::warn!(
                    "Failed to execute automation rule {} on conv {}: {}",
                    rule.id,
                    conv.id,
                    e
                );
            }
        }
    }
}

fn flatten_string_params(params: &[Value]) -> Vec<String> {
    let mut out = Vec::new();
    for p in params {
        if let Some(s) = p.as_str() {
            let t = s.trim();
            if !t.is_empty() {
                out.push(t.to_string());
            }
        } else if let Some(arr) = p.as_array() {
            for item in arr {
                if let Some(s) = item.as_str() {
                    let t = s.trim();
                    if !t.is_empty() {
                        out.push(t.to_string());
                    }
                }
            }
        }
    }
    out
}

fn extract_optional_i32_param(params: &[Value]) -> Option<i32> {
    let first = params.first()?;
    if first.is_null() {
        return None;
    }
    if let Some(n) = first.as_i64() {
        if n > 0 {
            return Some(n as i32);
        }
        return None;
    }
    if let Some(s) = first.as_str() {
        if let Ok(n) = s.trim().parse::<i32>() {
            if n > 0 {
                return Some(n);
            }
        }
    }
    None
}

async fn sync_cached_labels(db: &sqlx::PgPool, conv_id: i32) -> AppResult<Vec<String>> {
    let labels: Vec<String> = sqlx::query_scalar(
        r#"
        SELECT t.name FROM tags t
        INNER JOIN taggings tg ON tg.tag_id = t.id
        WHERE tg.taggable_type = 'Conversation' AND tg.taggable_id = $1 AND tg.context = 'labels'
        ORDER BY t.name ASC
        "#,
    )
    .bind(conv_id as i64)
    .fetch_all(db)
    .await?;

    let cached = labels.join(",");
    sqlx::query("UPDATE conversations SET cached_label_list = $1, updated_at = NOW() WHERE id = $2")
        .bind(cached)
        .bind(conv_id)
        .execute(db)
        .await?;

    Ok(labels)
}

pub async fn execute_actions(
    state: &AppState,
    account_id: i32,
    conv: &Conversation,
    actions: &[AutomationAction],
    actor_user_id: Option<i32>,
) -> AppResult<()> {
    for action in actions {
        match action.action_name.as_str() {
            "add_label" => {
                let names = flatten_string_params(&action.action_params);
                for name in names {
                    let tag_id: i32 = sqlx::query_scalar(
                        r#"
                        INSERT INTO tags (name) VALUES ($1)
                        ON CONFLICT (name) DO UPDATE SET name = EXCLUDED.name
                        RETURNING id
                        "#,
                    )
                    .bind(&name)
                    .fetch_one(&state.db)
                    .await?;

                    sqlx::query(
                        r#"
                        INSERT INTO taggings (tag_id, taggable_type, taggable_id, context)
                        VALUES ($1, 'Conversation', $2, 'labels')
                        ON CONFLICT (tag_id, taggable_type, taggable_id, context) DO NOTHING
                        "#,
                    )
                    .bind(tag_id)
                    .bind(conv.id as i64)
                    .execute(&state.db)
                    .await?;
                }
                let _ = sync_cached_labels(&state.db, conv.id).await;
                if let Ok(updated_conv) = sqlx::query_as::<_, Conversation>(
                    "SELECT * FROM conversations WHERE id = $1",
                )
                .bind(conv.id)
                .fetch_one(&state.db)
                .await
                {
                    if let Ok(view) = build_conversation_view(&state.db, updated_conv, false).await {
                        let _ = state.tx.send(WsEvent::new(
                            "conversation.updated",
                            json!({ "account_id": account_id, "conversation": view }),
                        ));
                    }
                }
            }
            "remove_label" => {
                let names = flatten_string_params(&action.action_params);
                if !names.is_empty() {
                    sqlx::query(
                        r#"
                        DELETE FROM taggings
                        WHERE taggable_type = 'Conversation'
                          AND taggable_id = $1
                          AND context = 'labels'
                          AND tag_id IN (SELECT id FROM tags WHERE name = ANY($2))
                        "#,
                    )
                    .bind(conv.id as i64)
                    .bind(&names)
                    .execute(&state.db)
                    .await?;
                    let _ = sync_cached_labels(&state.db, conv.id).await;
                }
            }
            "assign_team" => {
                let team_id = extract_optional_i32_param(&action.action_params);
                let updated = sqlx::query_as::<_, Conversation>(
                    "UPDATE conversations SET team_id = $1, updated_at = NOW() WHERE id = $2 RETURNING *",
                )
                .bind(team_id)
                .bind(conv.id)
                .fetch_one(&state.db)
                .await?;
                if let Ok(view) = build_conversation_view(&state.db, updated, false).await {
                    let _ = state.tx.send(WsEvent::new(
                        "team.changed",
                        json!({ "account_id": account_id, "conversation": view }),
                    ));
                }
            }
            "assign_agent" => {
                let assignee_id = extract_optional_i32_param(&action.action_params);
                let updated = sqlx::query_as::<_, Conversation>(
                    "UPDATE conversations SET assignee_id = $1, updated_at = NOW() WHERE id = $2 RETURNING *",
                )
                .bind(assignee_id)
                .bind(conv.id)
                .fetch_one(&state.db)
                .await?;
                if let Ok(view) = build_conversation_view(&state.db, updated, false).await {
                    let _ = state.tx.send(WsEvent::new(
                        "assignee.changed",
                        json!({ "account_id": account_id, "conversation": view }),
                    ));
                }
            }
            "change_status" | "resolve_conversation" | "snooze_conversation" => {
                let status = if action.action_name == "resolve_conversation" {
                    ConversationStatus::Resolved
                } else if action.action_name == "snooze_conversation" {
                    ConversationStatus::Snoozed
                } else if let Some(first) = action.action_params.first() {
                    if let Some(s) = first.as_str() {
                        ConversationStatus::from_str_opt(s).unwrap_or(ConversationStatus::Open)
                    } else if let Some(n) = first.as_i64() {
                        ConversationStatus::from_i32(n as i32)
                    } else {
                        ConversationStatus::Open
                    }
                } else {
                    ConversationStatus::Open
                };

                let prev_status = conv.status;
                let updated = sqlx::query_as::<_, Conversation>(
                    "UPDATE conversations SET status = $1, status_changed_at = NOW(), updated_at = NOW() WHERE id = $2 RETURNING *",
                )
                .bind(status as i32)
                .bind(conv.id)
                .fetch_one(&state.db)
                .await?;

                if status == ConversationStatus::Resolved
                    && prev_status != ConversationStatus::Resolved as i32
                {
                    let res_secs = (Utc::now() - conv.created_at).num_seconds().max(0) as f64;
                    let _ = sqlx::query(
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
                    .bind(updated.assignee_id)
                    .bind(conv.id)
                    .bind(conv.created_at)
                    .execute(&state.db)
                    .await;
                }

                let _ = state.tx.send(WsEvent::new(
                    "conversation.status_changed",
                    json!({
                        "account_id": account_id,
                        "id": updated.id,
                        "display_id": updated.display_id,
                        "status": status.as_str()
                    }),
                ));

                if let Ok(view) = build_conversation_view(&state.db, updated, false).await {
                    let v_json = serde_json::to_value(&view).unwrap_or_default();
                    webhooks::dispatch_event(
                        state,
                        account_id,
                        Some(conv.inbox_id),
                        "conversation_status_changed",
                        v_json.clone(),
                    );
                    if status == ConversationStatus::Resolved {
                        webhooks::dispatch_event(
                            state,
                            account_id,
                            Some(conv.inbox_id),
                            "conversation_resolved",
                            v_json,
                        );
                    }
                }
            }
            "mute_conversation" => {
                let updated = sqlx::query_as::<_, Conversation>(
                    "UPDATE conversations SET muted = TRUE, updated_at = NOW() WHERE id = $1 RETURNING *",
                )
                .bind(conv.id)
                .fetch_one(&state.db)
                .await?;
                if let Ok(view) = build_conversation_view(&state.db, updated, false).await {
                    let _ = state.tx.send(WsEvent::new(
                        "conversation.updated",
                        json!({ "account_id": account_id, "conversation": view }),
                    ));
                }
            }
            "change_priority" => {
                let prio = action
                    .action_params
                    .first()
                    .and_then(|v| {
                        if let Some(s) = v.as_str() {
                            ConversationPriority::from_str_opt(s)
                        } else if let Some(n) = v.as_i64() {
                            ConversationPriority::from_i32(n as i32)
                        } else {
                            None
                        }
                    })
                    .map(|p| p as i32);
                let updated = sqlx::query_as::<_, Conversation>(
                    "UPDATE conversations SET priority = $1, updated_at = NOW() WHERE id = $2 RETURNING *",
                )
                .bind(prio)
                .bind(conv.id)
                .fetch_one(&state.db)
                .await?;
                if let Ok(view) = build_conversation_view(&state.db, updated, false).await {
                    let _ = state.tx.send(WsEvent::new(
                        "conversation.updated",
                        json!({ "account_id": account_id, "conversation": view }),
                    ));
                }
            }
            "send_message" | "add_private_note" => {
                let content = action
                    .action_params
                    .first()
                    .and_then(|v| v.as_str())
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty());
                if let Some(text) = content {
                    let is_private = action.action_name == "add_private_note";
                    let _ = create_message_internal(
                        state,
                        CreateMessageParams {
                            account_id,
                            inbox_id: conv.inbox_id,
                            conversation_id: conv.id,
                            conversation_display_id: conv.display_id,
                            content: Some(text),
                            message_type: MessageType::Outgoing,
                            private: is_private,
                            content_type: ContentType::Text,
                            content_attributes: json!({}),
                            source_id: None,
                            sender_type: actor_user_id.map(|_| "User".to_string()),
                            sender_id: actor_user_id.map(|id| id as i64),
                            echo_id: None,
                            attachments: vec![],
                        },
                    )
                    .await;
                }
            }
            "send_webhook_event" => {
                if let Some(url) = action
                    .action_params
                    .first()
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| s.starts_with("http://") || s.starts_with("https://"))
                {
                    let payload = json!({
                        "account_id": account_id,
                        "conversation_id": conv.display_id,
                        "id": conv.id,
                        "display_id": conv.display_id,
                        "inbox_id": conv.inbox_id,
                    });
                    webhooks::send_webhook_url(
                        state,
                        url.to_string(),
                        None,
                        "automation_event.triggered",
                        payload,
                    );
                }
            }
            _ => {}
        }
    }
    Ok(())
}
