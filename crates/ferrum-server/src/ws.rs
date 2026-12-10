use crate::state::AppState;
use axum::{
    extract::{
        ws::{Message as WsMessage, WebSocket, WebSocketUpgrade},
        State,
    },
    response::Response,
    routing::get,
    Router,
};
use chrono::{DateTime, Duration, Utc};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::HashMap;
use tokio::sync::{broadcast, RwLock};

const PRESENCE_TTL_SECONDS: i64 = 90;

#[derive(Debug, Default)]
pub struct WsHub {
    /// Key: (account_id, kind "user"|"contact", id) -> last_seen
    presence: RwLock<HashMap<(i32, String, i64), DateTime<Utc>>>,
    /// Cache: (account_id, display_id) -> contact_inbox_id
    conv_contact_cache: RwLock<HashMap<(i32, i32), i64>>,
}

impl WsHub {
    pub fn new() -> Self {
        Self::default()
    }

    pub async fn update_presence(
        &self,
        account_id: i32,
        kind: &str,
        id: i64,
    ) -> (Value, Value) {
        let now = Utc::now();
        let cutoff = now - Duration::seconds(PRESENCE_TTL_SECONDS);
        let mut map = self.presence.write().await;
        map.retain(|_, ts| *ts >= cutoff);
        map.insert((account_id, kind.to_string(), id), now);

        let mut users = serde_json::Map::new();
        let mut contacts = serde_json::Map::new();
        for (acct, k, entity_id) in map.keys() {
            if *acct == account_id {
                if k == "user" {
                    users.insert(entity_id.to_string(), Value::String("online".to_string()));
                } else if k == "contact" {
                    contacts.insert(entity_id.to_string(), Value::String("online".to_string()));
                }
            }
        }
        (Value::Object(users), Value::Object(contacts))
    }

    pub async fn get_contact_inbox_id(
        &self,
        db: &PgPool,
        account_id: i32,
        display_id: i32,
    ) -> Option<i64> {
        {
            let cache = self.conv_contact_cache.read().await;
            if let Some(&cid) = cache.get(&(account_id, display_id)) {
                return Some(cid);
            }
        }

        let cid: Option<i64> = sqlx::query_scalar(
            "SELECT contact_inbox_id FROM conversations WHERE account_id = $1 AND display_id = $2 LIMIT 1",
        )
        .bind(account_id)
        .bind(display_id)
        .fetch_optional(db)
        .await
        .ok()
        .flatten()
        .flatten();

        if let Some(id) = cid {
            let mut cache = self.conv_contact_cache.write().await;
            if cache.len() > 10_000 {
                cache.clear();
            }
            cache.insert((account_id, display_id), id);
        }
        cid
    }
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/cable", get(ws_handler))
        .route("/ws", get(ws_handler))
}

async fn ws_handler(ws: WebSocketUpgrade, State(state): State<AppState>) -> Response {
    ws.on_upgrade(move |socket| handle_socket(socket, state))
}

#[derive(Debug, Clone)]
enum Subscriber {
    Agent {
        user_id: i32,
        account_ids: Vec<i32>,
    },
    Contact {
        contact_inbox_id: i64,
        contact_id: i32,
        account_id: i32,
    },
}

#[derive(Debug, Clone)]
struct Subscription {
    identifier: String,
    subscriber: Subscriber,
}

fn parse_json_or_string_field(val: Option<&Value>) -> Option<Value> {
    let v = val?;
    if let Some(s) = v.as_str() {
        serde_json::from_str::<Value>(s).ok()
    } else if v.is_object() {
        Some(v.clone())
    } else {
        None
    }
}

async fn resolve_subscription(
    db: &PgPool,
    ident_val: &Value,
) -> Option<Subscriber> {
    let channel = ident_val.get("channel").and_then(|v| v.as_str())?;
    if channel != "RoomChannel" {
        return None;
    }
    let pubsub_token = ident_val
        .get("pubsub_token")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())?;

    // 1. Try Agent (users.pubsub_token)
    let user_id: Option<i32> =
        sqlx::query_scalar("SELECT id FROM users WHERE pubsub_token = $1 LIMIT 1")
            .bind(pubsub_token)
            .fetch_optional(db)
            .await
            .ok()
            .flatten();

    if let Some(uid) = user_id {
        if let Some(req_uid) = ident_val.get("user_id").and_then(|v| v.as_i64()) {
            if req_uid != uid as i64 {
                return None;
            }
        }
        let user_accounts: Vec<i32> = sqlx::query_scalar(
            "SELECT account_id FROM account_users WHERE user_id = $1",
        )
        .bind(uid)
        .fetch_all(db)
        .await
        .ok()?;

        if let Some(req_aid) = ident_val.get("account_id").and_then(|v| v.as_i64()) {
            let aid = req_aid as i32;
            if !user_accounts.contains(&aid) {
                return None;
            }
            return Some(Subscriber::Agent {
                user_id: uid,
                account_ids: vec![aid],
            });
        }

        if user_accounts.is_empty() {
            return None;
        }
        return Some(Subscriber::Agent {
            user_id: uid,
            account_ids: user_accounts,
        });
    }

    // 2. Try Contact (contact_inboxes.pubsub_token)
    #[derive(sqlx::FromRow)]
    struct ContactSubRow {
        contact_inbox_id: i64,
        contact_id: i32,
        account_id: i32,
    }

    let contact_row = sqlx::query_as::<_, ContactSubRow>(
        r#"
        SELECT ci.id AS contact_inbox_id, ci.contact_id, c.account_id
        FROM contact_inboxes ci
        INNER JOIN contacts c ON c.id = ci.contact_id
        WHERE ci.pubsub_token = $1
        LIMIT 1
        "#,
    )
    .bind(pubsub_token)
    .fetch_optional(db)
    .await
    .ok()
    .flatten()?;

    Some(Subscriber::Contact {
        contact_inbox_id: contact_row.contact_inbox_id,
        contact_id: contact_row.contact_id,
        account_id: contact_row.account_id,
    })
}

async fn should_forward_to_contact(
    state: &AppState,
    contact_inbox_id: i64,
    account_id: i32,
    event: &str,
    data: &Value,
) -> Option<Value> {
    const ALLOWED_EVENTS: &[&str] = &[
        "message.created",
        "message.updated",
        "conversation.created",
        "conversation.status_changed",
        "conversation.typing_on",
        "conversation.typing_off",
        "presence.update",
    ];
    if !ALLOWED_EVENTS.contains(&event) {
        return None;
    }

    if data.get("account_id").and_then(|v| v.as_i64()) != Some(account_id as i64) {
        return None;
    }

    if data.get("private").and_then(|v| v.as_bool()) == Some(true)
        || data.get("is_private").and_then(|v| v.as_bool()) == Some(true)
    {
        return None;
    }

    if event == "presence.update" {
        let mut redacted = data.clone();
        if let Some(obj) = redacted.as_object_mut() {
            obj.insert("contacts".to_string(), json!({}));
        }
        return Some(redacted);
    }

    if event == "conversation.created" {
        if let Some(cid) = data
            .get("conversation")
            .and_then(|c| c.get("contact_inbox_id"))
            .and_then(|v| v.as_i64())
        {
            return if cid == contact_inbox_id {
                Some(data.clone())
            } else {
                None
            };
        }
        let display_id = data
            .get("conversation")
            .and_then(|c| c.get("display_id"))
            .and_then(|v| v.as_i64())
            .map(|v| v as i32)?;
        let resolved = state
            .ws_hub
            .get_contact_inbox_id(&state.db, account_id, display_id)
            .await?;
        return if resolved == contact_inbox_id {
            Some(data.clone())
        } else {
            None
        };
    }

    // message.created, message.updated, conversation.status_changed, conversation.typing_on/off
    let display_id = data
        .get("conversation_id")
        .and_then(|v| v.as_i64())
        .or_else(|| data.get("display_id").and_then(|v| v.as_i64()))
        .or_else(|| {
            data.get("conversation")
                .and_then(|c| c.get("display_id"))
                .and_then(|v| v.as_i64())
        })
        .map(|v| v as i32)?;

    let resolved = state
        .ws_hub
        .get_contact_inbox_id(&state.db, account_id, display_id)
        .await?;
    if resolved == contact_inbox_id {
        Some(data.clone())
    } else {
        None
    }
}

async fn handle_socket(socket: WebSocket, state: AppState) {
    let (mut sender, mut receiver) = socket.split();

    // Send ActionCable welcome
    if sender
        .send(WsMessage::Text(json!({ "type": "welcome" }).to_string().into()))
        .await
        .is_err()
    {
        return;
    }

    let mut rx = state.tx.subscribe();
    let mut subscription: Option<Subscription> = None;
    let mut ping_interval = tokio::time::interval(std::time::Duration::from_secs(15));
    ping_interval.tick().await;

    loop {
        tokio::select! {
            _ = ping_interval.tick() => {
                let ping = json!({
                    "type": "ping",
                    "message": Utc::now().timestamp()
                });
                if sender.send(WsMessage::Text(ping.to_string().into())).await.is_err() {
                    break;
                }
            }
            ev_res = rx.recv() => {
                match ev_res {
                    Ok(ev) => {
                        let Some(ref sub) = subscription else { continue; };
                        match &sub.subscriber {
                            Subscriber::Agent { user_id, account_ids } => {
                                let Some(aid) = ev.data.get("account_id").and_then(|v| v.as_i64()) else {
                                    continue;
                                };
                                if !account_ids.contains(&(aid as i32)) {
                                    continue;
                                }
                                if ev.event == "notification_created"
                                    && ev.data.get("user_id").and_then(|v| v.as_i64())
                                        != Some(*user_id as i64)
                                {
                                    continue;
                                }
                                let frame = json!({
                                    "identifier": sub.identifier,
                                    "message": {
                                        "event": ev.event,
                                        "data": ev.data
                                    }
                                });
                                if sender.send(WsMessage::Text(frame.to_string().into())).await.is_err() {
                                    break;
                                }
                            }
                            Subscriber::Contact { contact_inbox_id, account_id, .. } => {
                                if let Some(filtered_data) = should_forward_to_contact(
                                    &state,
                                    *contact_inbox_id,
                                    *account_id,
                                    &ev.event,
                                    &ev.data,
                                ).await {
                                    let frame = json!({
                                        "identifier": sub.identifier,
                                        "message": {
                                            "event": ev.event,
                                            "data": filtered_data
                                        }
                                    });
                                    if sender.send(WsMessage::Text(frame.to_string().into())).await.is_err() {
                                        break;
                                    }
                                }
                            }
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
            msg_res = receiver.next() => {
                match msg_res {
                    Some(Ok(WsMessage::Text(text))) => {
                        let Ok(cmd_val) = serde_json::from_str::<Value>(&text) else {
                            continue;
                        };
                        let command = cmd_val.get("command").and_then(|v| v.as_str()).unwrap_or("");
                        let raw_ident = cmd_val
                            .get("identifier")
                            .and_then(|v| v.as_str())
                            .map(|s| s.to_string())
                            .unwrap_or_else(|| {
                                cmd_val.get("identifier").map(|v| v.to_string()).unwrap_or_default()
                            });

                        match command {
                            "subscribe" => {
                                let Some(ident_val) = parse_json_or_string_field(cmd_val.get("identifier")) else {
                                    let rej = json!({ "identifier": raw_ident, "type": "reject_subscription" });
                                    let _ = sender.send(WsMessage::Text(rej.to_string().into())).await;
                                    continue;
                                };
                                match resolve_subscription(&state.db, &ident_val).await {
                                    Some(sub_info) => {
                                        subscription = Some(Subscription {
                                            identifier: raw_ident.clone(),
                                            subscriber: sub_info,
                                        });
                                        let conf = json!({
                                            "identifier": raw_ident,
                                            "type": "confirm_subscription"
                                        });
                                        if sender.send(WsMessage::Text(conf.to_string().into())).await.is_err() {
                                            break;
                                        }
                                    }
                                    None => {
                                        let rej = json!({
                                            "identifier": raw_ident,
                                            "type": "reject_subscription"
                                        });
                                        if sender.send(WsMessage::Text(rej.to_string().into())).await.is_err() {
                                            break;
                                        }
                                    }
                                }
                            }
                            "message" => {
                                let Some(ref sub) = subscription else { continue; };
                                let Some(data_val) = parse_json_or_string_field(cmd_val.get("data")) else {
                                    continue;
                                };
                                let action = data_val.get("action").and_then(|v| v.as_str()).unwrap_or("");
                                if action == "update_presence" {
                                    match &sub.subscriber {
                                        Subscriber::Agent { user_id, account_ids } => {
                                            for &aid in account_ids {
                                                let (users, contacts) = state
                                                    .ws_hub
                                                    .update_presence(aid, "user", *user_id as i64)
                                                    .await;
                                                let _ = state.tx.send(ferrum_core::ws::WsEvent::new(
                                                    "presence.update",
                                                    json!({
                                                        "account_id": aid,
                                                        "users": users,
                                                        "contacts": contacts
                                                    }),
                                                ));
                                            }
                                        }
                                        Subscriber::Contact { contact_id, account_id, .. } => {
                                            let (users, contacts) = state
                                                .ws_hub
                                                .update_presence(*account_id, "contact", *contact_id as i64)
                                                .await;
                                            let _ = state.tx.send(ferrum_core::ws::WsEvent::new(
                                                "presence.update",
                                                json!({
                                                    "account_id": *account_id,
                                                    "users": users,
                                                    "contacts": contacts
                                                }),
                                            ));
                                        }
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                    Some(Ok(WsMessage::Ping(payload))) => {
                        if sender.send(WsMessage::Pong(payload)).await.is_err() {
                            break;
                        }
                    }
                    Some(Ok(WsMessage::Close(_))) | None => break,
                    Some(Err(_)) => break,
                    _ => {}
                }
            }
        }
    }
}
