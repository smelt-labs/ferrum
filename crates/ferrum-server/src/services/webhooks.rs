use crate::state::AppState;
use chrono::Utc;
use ferrum_core::models::webhook::Webhook;
use hmac::{Hmac, Mac};
use serde_json::{json, Value};
use sha2::Sha256;

type HmacSha256 = Hmac<Sha256>;

fn sign_payload(secret: &str, body: &[u8]) -> Option<String> {
    let mut mac = HmacSha256::new_from_slice(secret.as_bytes()).ok()?;
    mac.update(body);
    let result = mac.finalize();
    Some(format!("sha256={}", hex::encode(result.into_bytes())))
}

pub fn dispatch_event(
    state: &AppState,
    account_id: i32,
    inbox_id: Option<i32>,
    event_name: &str,
    payload: Value,
) {
    let db = state.db.clone();
    let http_client = state.http_client.clone();
    let event = event_name.to_string();

    tokio::spawn(async move {
        let mut body_val = match payload {
            Value::Object(mut map) => {
                map.insert("event".to_string(), Value::String(event.clone()));
                Value::Object(map)
            }
            other => json!({
                "event": event,
                "data": other
            }),
        };
        if let Some(obj) = body_val.as_object_mut() {
            obj.entry("account_id".to_string())
                .or_insert_with(|| json!(account_id));
        }

        let body_str = match serde_json::to_string(&body_val) {
            Ok(s) => s,
            Err(e) => {
                tracing::warn!("Failed to serialize webhook payload for {}: {}", event, e);
                return;
            }
        };

        let mut targets: Vec<(String, Option<String>)> = Vec::new();

        // 1. Account / Inbox webhooks
        let filter_json = json!([event]);
        match sqlx::query_as::<_, Webhook>(
            "SELECT * FROM webhooks WHERE account_id = $1 AND subscriptions @> $2::jsonb",
        )
        .bind(account_id)
        .bind(filter_json)
        .fetch_all(&db)
        .await
        {
            Ok(hooks) => {
                for w in hooks {
                    if w.webhook_type == 0 || (w.webhook_type == 1 && w.inbox_id == inbox_id) {
                        targets.push((w.url, w.secret));
                    }
                }
            }
            Err(e) => {
                tracing::warn!("Failed to query webhooks for account {}: {}", account_id, e);
            }
        }

        // 2. Channel::Api webhook_url
        if let Some(iid) = inbox_id {
            #[derive(sqlx::FromRow)]
            struct ApiChannelHook {
                webhook_url: Option<String>,
                secret: Option<String>,
                hmac_token: Option<String>,
            }
            if let Ok(Some(ch)) = sqlx::query_as::<_, ApiChannelHook>(
                r#"
                SELECT ca.webhook_url, ca.secret, ca.hmac_token
                FROM inboxes i
                INNER JOIN channel_api ca ON ca.id = i.channel_id
                WHERE i.id = $1 AND i.account_id = $2 AND i.channel_type = 'Channel::Api'
                LIMIT 1
                "#,
            )
            .bind(iid)
            .bind(account_id)
            .fetch_optional(&db)
            .await
            {
                if let Some(url) = ch.webhook_url.filter(|u| !u.trim().is_empty()) {
                    let sec = ch.secret.or(ch.hmac_token);
                    targets.push((url, sec));
                }
            }

            // 3. Active AgentBot attached to this inbox
            if matches!(
                event.as_str(),
                "message_created"
                    | "message_updated"
                    | "conversation_created"
                    | "conversation_status_changed"
                    | "conversation_updated"
            ) {
                #[derive(sqlx::FromRow)]
                struct BotHook {
                    outgoing_url: Option<String>,
                    secret: Option<String>,
                }
                if let Ok(bots) = sqlx::query_as::<_, BotHook>(
                    r#"
                    SELECT ab.outgoing_url, ab.secret
                    FROM agent_bot_inboxes abi
                    INNER JOIN agent_bots ab ON ab.id = abi.agent_bot_id
                    WHERE abi.inbox_id = $1 AND abi.account_id = $2 AND abi.status = 0 AND ab.outgoing_url IS NOT NULL
                    "#,
                )
                .bind(iid)
                .bind(account_id)
                .fetch_all(&db)
                .await
                {
                    for b in bots {
                        if let Some(url) = b.outgoing_url.filter(|u| !u.trim().is_empty()) {
                            targets.push((url, b.secret));
                        }
                    }
                }
            }
        }

        for (url, secret) in targets {
            deliver_single(&http_client, &url, secret.as_deref(), &body_str).await;
        }
    });
}

pub fn send_webhook_url(
    state: &AppState,
    url: String,
    secret: Option<String>,
    event_name: &str,
    payload: Value,
) {
    let http_client = state.http_client.clone();
    let event = event_name.to_string();
    tokio::spawn(async move {
        let body_val = match payload {
            Value::Object(mut map) => {
                map.insert("event".to_string(), Value::String(event.clone()));
                Value::Object(map)
            }
            other => json!({ "event": event, "data": other }),
        };
        if let Ok(body_str) = serde_json::to_string(&body_val) {
            deliver_single(&http_client, &url, secret.as_deref(), &body_str).await;
        }
    });
}

async fn deliver_single(
    http_client: &reqwest::Client,
    url: &str,
    secret: Option<&str>,
    body_str: &str,
) {
    let mut req = http_client
        .post(url)
        .header("Content-Type", "application/json")
        .header("X-Chatwoot-Timestamp", Utc::now().timestamp().to_string());

    if let Some(sec) = secret.filter(|s| !s.is_empty()) {
        if let Some(sig) = sign_payload(sec, body_str.as_bytes()) {
            req = req.header("X-Chatwoot-Signature", sig);
        }
    }

    match req.body(body_str.to_string()).send().await {
        Ok(resp) => {
            if !resp.status().is_success() {
                tracing::warn!(
                    "Webhook delivery to {} returned non-2xx status {}",
                    url,
                    resp.status()
                );
            }
        }
        Err(e) => {
            tracing::warn!("Webhook delivery to {} failed: {}", url, e);
        }
    }
}
