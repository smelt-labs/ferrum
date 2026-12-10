use axum::{
    body::Body,
    http::{header, Request, StatusCode},
};
use ferrum_core::{config::Config, db, ws::WsEvent};
use ferrum_server::{build_router, state::AppState};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use sqlx::{Connection, PgConnection, PgPool};
use tokio::sync::broadcast;
use tower::ServiceExt;

static TEST_DB_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
const TEST_DB_ADVISORY_LOCK_ID: i64 = 0x4645_5252_554D_5445;

pub struct TestDbGuard {
    _in_process: tokio::sync::MutexGuard<'static, ()>,
    _advisory_conn: PgConnection,
}

async fn setup_test_db() -> (PgPool, TestDbGuard) {
    let in_process = TEST_DB_LOCK.lock().await;
    let base_url = std::env::var("TEST_ADMIN_DATABASE_URL")
        .unwrap_or_else(|_| "postgres://ferrum:ferrum@localhost:5432/postgres".to_string());
    let test_db_url = std::env::var("TEST_DATABASE_URL")
        .unwrap_or_else(|_| "postgres://ferrum:ferrum@localhost:5432/ferrum_test".to_string());

    let mut advisory_conn = PgConnection::connect(&base_url)
        .await
        .expect("Failed to connect to Postgres admin DB for advisory lock");
    sqlx::query("SELECT pg_advisory_lock($1)")
        .bind(TEST_DB_ADVISORY_LOCK_ID)
        .execute(&mut advisory_conn)
        .await
        .expect("Failed to acquire PostgreSQL advisory lock");

    let exists: Option<i32> =
        sqlx::query_scalar("SELECT 1 FROM pg_database WHERE datname = 'ferrum_test'")
            .fetch_optional(&mut advisory_conn)
            .await
            .unwrap();
    if exists.is_none() {
        sqlx::query("CREATE DATABASE ferrum_test")
            .execute(&mut advisory_conn)
            .await
            .expect("Failed to create ferrum_test database");
    }

    let pool = db::init_pool(&test_db_url)
        .await
        .expect("Failed to initialize test DB and run migrations");

    sqlx::query("TRUNCATE TABLE accounts, users, access_tokens, portals, tags RESTART IDENTITY CASCADE")
        .execute(&pool)
        .await
        .expect("Failed to truncate test tables");

    let seqs: Vec<String> = sqlx::query_scalar(
        "SELECT sequencename FROM pg_sequences WHERE schemaname = 'public' AND (sequencename LIKE 'conv_dpid_seq_%' OR sequencename LIKE 'camp_dpid_seq_%')",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    for seq in seqs {
        sqlx::query(&format!("DROP SEQUENCE IF EXISTS {}", seq))
            .execute(&pool)
            .await
            .unwrap();
    }

    (
        pool,
        TestDbGuard {
            _in_process: in_process,
            _advisory_conn: advisory_conn,
        },
    )
}

fn test_state(pool: PgPool) -> AppState {
    let config = Config {
        host: "127.0.0.1".to_string(),
        port: 3004,
        database_url: "postgres://ferrum:ferrum@localhost:5432/ferrum_test".to_string(),
        jwt_secret: "test-secret-key-for-ferrum-integration-tests".to_string(),
        upload_dir: "./uploads".to_string(),
    };
    let (tx, _) = broadcast::channel::<WsEvent>(64);
    AppState {
        db: pool,
        config,
        tx,
        http_client: ferrum_server::state::default_http_client(),
        ws_hub: std::sync::Arc::new(ferrum_server::ws::WsHub::new()),
    }
}

async fn read_json(resp: axum::response::Response) -> Value {
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    serde_json::from_slice(&bytes).unwrap_or(Value::Null)
}

#[tokio::test]
async fn test_m1_end_to_end_flow() {
    let (pool, _guard) = setup_test_db().await;
    let app = build_router(test_state(pool.clone()));

    // 1. GET /api/info
    let res = app
        .clone()
        .oneshot(Request::builder().uri("/api/info").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body = read_json(res).await;
    assert_eq!(body["ok"], true);
    assert_eq!(body["name"], "ferrum");
    assert_eq!(body["runtime"], "rust-axum-postgres");

    // 2. SPA fallback serves placeholder index.html
    let res = app
        .clone()
        .oneshot(Request::builder().uri("/app/login").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let html_bytes = res.into_body().collect().await.unwrap().to_bytes();
    let html = String::from_utf8_lossy(&html_bytes);
    assert!(html.contains("Ferrum"));

    // 3. GET /api/auth/status -> needSetup = true
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/auth/status")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(read_json(res).await["needSetup"], true);

    // 4. POST /api/auth/setup -> creates admin + account
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/auth/setup")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "name": "Alice Admin",
                        "email": "alice@ferrum.local",
                        "password": "password123",
                        "account_name": "Acme Support"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::CREATED);
    let setup_body = read_json(res).await;
    assert_eq!(setup_body["ok"], true);
    let admin_jwt = setup_body["token"].as_str().unwrap().to_string();
    let account_id = setup_body["user"]["account_id"].as_i64().unwrap() as i32;
    let initial_access_token = setup_body["user"]["access_token"].as_str().unwrap().to_string();
    assert_eq!(setup_body["user"]["role"], "administrator");

    // 5. GET /api/auth/status -> needSetup = false
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/auth/status")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(read_json(res).await["needSetup"], false);

    // 6. Verify PostgreSQL display_id trigger on conversations
    let inbox_id: i32 = sqlx::query_scalar(
        "INSERT INTO inboxes (channel_id, channel_type, account_id, name) VALUES (1, 'Channel::WebWidget', $1, 'Web') RETURNING id",
    )
    .bind(account_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    let dpid1: i32 = sqlx::query_scalar(
        "INSERT INTO conversations (account_id, inbox_id) VALUES ($1, $2) RETURNING display_id",
    )
    .bind(account_id)
    .bind(inbox_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    let dpid2: i32 = sqlx::query_scalar(
        "INSERT INTO conversations (account_id, inbox_id) VALUES ($1, $2) RETURNING display_id",
    )
    .bind(account_id)
    .bind(inbox_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(dpid1, 1);
    assert_eq!(dpid2, 2);

    // 7. POST /auth/sign_in -> valid + Devise headers
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/auth/sign_in")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "email": "alice@ferrum.local",
                        "password": "password123"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let devise_token = res
        .headers()
        .get("access-token")
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    let devise_client = res
        .headers()
        .get("client")
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    let devise_uid = res
        .headers()
        .get("uid")
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();

    // 8. GET /api/v1/profile via api_access_token and Devise headers
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/profile")
                .header("api_access_token", &initial_access_token)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(read_json(res).await["email"], "alice@ferrum.local");

    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/profile")
                .header("access-token", &devise_token)
                .header("client", &devise_client)
                .header("uid", &devise_uid)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);

    // 9. POST /api/v1/profile/availability -> busy
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/profile/availability")
                .header(header::AUTHORIZATION, format!("Bearer {}", admin_jwt))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(json!({ "availability": "busy" }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(read_json(res).await["availability_status"], "busy");

    // 10. POST /api/v1/profile/reset_access_token -> rotates token
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/profile/reset_access_token")
                .header(header::AUTHORIZATION, format!("Bearer {}", admin_jwt))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let new_access_token = read_json(res).await["access_token"]
        .as_str()
        .unwrap()
        .to_string();
    assert_ne!(new_access_token, initial_access_token);

    // Old access token must fail
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/profile")
                .header("api_access_token", &initial_access_token)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);

    // 11. Agents CRUD + RBAC
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/accounts/{}/agents", account_id))
                .header(header::AUTHORIZATION, format!("Bearer {}", admin_jwt))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "name": "Bob Agent",
                        "email": "bob@ferrum.local",
                        "role": "agent",
                        "password": "bobpassword123"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let bob_body = read_json(res).await;
    let bob_id = bob_body["id"].as_i64().unwrap();
    assert_eq!(bob_body["role"], "agent");

    // Sign in as Bob (agent role) and verify Bob cannot create agents
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/auth/sign_in")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "email": "bob@ferrum.local",
                        "password": "bobpassword123"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let bob_jwt = read_json(res).await["token"].as_str().unwrap().to_string();

    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/accounts/{}/agents", account_id))
                .header(header::AUTHORIZATION, format!("Bearer {}", bob_jwt))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "name": "Unauthorized",
                        "email": "unauth@ferrum.local",
                        "role": "agent"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);

    // Admin lists agents -> 2
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/accounts/{}/agents", account_id))
                .header(header::AUTHORIZATION, format!("Bearer {}", admin_jwt))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(read_json(res).await.as_array().unwrap().len(), 2);

    // Admin updates Bob to administrator
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PATCH")
                .uri(format!("/api/v1/accounts/{}/agents/{}", account_id, bob_id))
                .header(header::AUTHORIZATION, format!("Bearer {}", admin_jwt))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(json!({ "role": "administrator" }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(read_json(res).await["role"], "administrator");

    // Admin deletes Bob
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri(format!("/api/v1/accounts/{}/agents/{}", account_id, bob_id))
                .header(header::AUTHORIZATION, format!("Bearer {}", admin_jwt))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);

    // 12. DELETE /auth/sign_out
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri("/auth/sign_out")
                .header("access-token", &devise_token)
                .header("client", &devise_client)
                .header("uid", &devise_uid)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
}

#[tokio::test]
async fn test_m1_gate1_security_and_validation_fixes() {
    let (pool, _guard) = setup_test_db().await;
    let app = build_router(test_state(pool));

    // Setup initial admin (Alice)
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/auth/setup")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "name": "Alice Admin",
                        "email": "alice@ferrum.local",
                        "password": "password123",
                        "account_name": "Acme Support"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::CREATED);
    let setup_body = read_json(res).await;
    let admin_jwt = setup_body["token"].as_str().unwrap().to_string();
    let admin_id = setup_body["user"]["id"].as_i64().unwrap();
    let account_id = setup_body["user"]["account_id"].as_i64().unwrap();

    // 1. Unknown /api/* and /public/api/* routes return 404 JSON (not SPA HTML)
    for path in ["/api/v1/does_not_exist", "/public/api/v1/does_not_exist"] {
        let res = app
            .clone()
            .oneshot(Request::builder().uri(path).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::NOT_FOUND, "path: {}", path);
        let body = read_json(res).await;
        assert_eq!(body["ok"], false);
        assert_eq!(body["error"], "Not found");
    }

    // 2. Last-administrator demotion is blocked with 422
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PATCH")
                .uri(format!("/api/v1/accounts/{}/agents/{}", account_id, admin_id))
                .header(header::AUTHORIZATION, format!("Bearer {}", admin_jwt))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(json!({ "role": "agent" }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let body = read_json(res).await;
    assert_eq!(body["ok"], false);
    assert!(body["error"]
        .as_str()
        .unwrap()
        .contains("Cannot demote the last administrator"));

    // 3. Create Bob (agent) and test PATCH /api/v1/profile duplicate email returns 422
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/accounts/{}/agents", account_id))
                .header(header::AUTHORIZATION, format!("Bearer {}", admin_jwt))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "name": "Bob Agent",
                        "email": "bob@ferrum.local",
                        "role": "agent",
                        "password": "bobpassword123"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);

    // Sign in as Bob (session 1)
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/auth/sign_in")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "email": "bob@ferrum.local",
                        "password": "bobpassword123"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let bob_token_1 = res.headers().get("access-token").unwrap().to_str().unwrap().to_string();
    let bob_client_1 = res.headers().get("client").unwrap().to_str().unwrap().to_string();
    let bob_uid_1 = res.headers().get("uid").unwrap().to_str().unwrap().to_string();

    // Bob tries to change profile email to Alice's email (case-insensitive) -> 422
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PATCH")
                .uri("/api/v1/profile")
                .header(header::AUTHORIZATION, format!("Bearer {}", bob_token_1))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(json!({ "email": "ALICE@ferrum.local" }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(read_json(res).await["ok"], false);

    // 4a. Devise headers without `client` must be rejected
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/profile")
                .header("access-token", &bob_token_1)
                .header("uid", &bob_uid_1)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);

    // 4b. Sign out via Devise headers -> revokes BOTH Devise headers AND Bearer JWT
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri("/auth/sign_out")
                .header("access-token", &bob_token_1)
                .header("client", &bob_client_1)
                .header("uid", &bob_uid_1)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);

    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/profile")
                .header("access-token", &bob_token_1)
                .header("client", &bob_client_1)
                .header("uid", &bob_uid_1)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);

    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/profile")
                .header(header::AUTHORIZATION, format!("Bearer {}", bob_token_1))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);

    // 4c. Sign in again (session 2), sign out via Bearer JWT -> revokes BOTH Bearer JWT and Devise headers
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/auth/sign_in")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "email": "bob@ferrum.local",
                        "password": "bobpassword123"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let bob_token_2 = res.headers().get("access-token").unwrap().to_str().unwrap().to_string();
    let bob_client_2 = res.headers().get("client").unwrap().to_str().unwrap().to_string();
    let bob_uid_2 = res.headers().get("uid").unwrap().to_str().unwrap().to_string();

    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri("/auth/sign_out")
                .header(header::AUTHORIZATION, format!("Bearer {}", bob_token_2))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);

    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/profile")
                .header(header::AUTHORIZATION, format!("Bearer {}", bob_token_2))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);

    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/profile")
                .header("access-token", &bob_token_2)
                .header("client", &bob_client_2)
                .header("uid", &bob_uid_2)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
}

async fn setup_admin_and_account(app: &axum::Router) -> (String, i32, i32) {
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/auth/setup")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "accountName": "M2 Test Corp",
                        "name": "M2 Admin",
                        "email": "m2admin@ferrum.local",
                        "password": "password123"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::CREATED);
    let body = read_json(res).await;
    let token = body["token"].as_str().unwrap().to_string();
    let account_id = body["user"]["account_id"].as_i64().unwrap() as i32;
    let user_id = body["user"]["id"].as_i64().unwrap() as i32;
    (token, account_id, user_id)
}

#[tokio::test]
async fn test_m2_inboxes_teams_labels_canned() {
    let (pool, _guard) = setup_test_db().await;
    let app = build_router(test_state(pool));
    let (token, account_id, admin_id) = setup_admin_and_account(&app).await;

    // Invalid timezone -> 422
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/accounts/{}/inboxes", account_id))
                .header(header::AUTHORIZATION, format!("Bearer {}", token))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "name": "Bad TZ Inbox",
                        "timezone": "Mars/Olympus_Mons",
                        "channel": { "type": "web_widget" }
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);

    // Create WebWidget inbox
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/accounts/{}/inboxes", account_id))
                .header(header::AUTHORIZATION, format!("Bearer {}", token))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "name": "Support Widget",
                        "timezone": "America/New_York",
                        "channel": {
                            "type": "web_widget",
                            "website_url": "https://example.com",
                            "widget_color": "#ff0000",
                            "welcome_title": "Hi!"
                        }
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let inbox = read_json(res).await;
    let inbox_id = inbox["id"].as_i64().unwrap() as i32;
    assert_eq!(inbox["channel_type"], "Channel::WebWidget");
    assert!(inbox["website_token"].as_str().is_some());
    assert!(inbox["hmac_token"].as_str().is_some());
    assert_eq!(inbox["working_hours"].as_array().unwrap().len(), 7);

    // Add & get inbox members
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/accounts/{}/inbox_members", account_id))
                .header(header::AUTHORIZATION, format!("Bearer {}", token))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "inbox_id": inbox_id, "user_ids": [admin_id] }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);

    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!(
                    "/api/v1/accounts/{}/inbox_members/{}",
                    account_id, inbox_id
                ))
                .header(header::AUTHORIZATION, format!("Bearer {}", token))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let members = read_json(res).await;
    assert_eq!(members["payload"].as_array().unwrap().len(), 1);
    assert_eq!(members["payload"][0]["id"], admin_id);

    // Teams + duplicate 422 + team_members
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/accounts/{}/teams", account_id))
                .header(header::AUTHORIZATION, format!("Bearer {}", token))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(json!({ "name": "Support" }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let team_id = read_json(res).await["id"].as_i64().unwrap() as i32;

    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/accounts/{}/teams", account_id))
                .header(header::AUTHORIZATION, format!("Bearer {}", token))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(json!({ "name": "Support" }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);

    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!(
                    "/api/v1/accounts/{}/teams/{}/team_members",
                    account_id, team_id
                ))
                .header(header::AUTHORIZATION, format!("Bearer {}", token))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(json!({ "user_ids": [admin_id] }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(read_json(res).await.as_array().unwrap().len(), 1);

    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri(format!(
                    "/api/v1/accounts/{}/teams/{}/team_members",
                    account_id, team_id
                ))
                .header(header::AUTHORIZATION, format!("Bearer {}", token))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(json!({ "user_ids": [admin_id] }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);

    // Labels + duplicate 422
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/accounts/{}/labels", account_id))
                .header(header::AUTHORIZATION, format!("Bearer {}", token))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(json!({ "title": "vip" }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);

    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/accounts/{}/labels", account_id))
                .header(header::AUTHORIZATION, format!("Bearer {}", token))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(json!({ "title": "VIP" }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);

    // Canned responses + search
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/accounts/{}/canned_responses", account_id))
                .header(header::AUTHORIZATION, format!("Bearer {}", token))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "short_code": "greet", "content": "Hello there!" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);

    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!(
                    "/api/v1/accounts/{}/canned_responses?search=greet",
                    account_id
                ))
                .header(header::AUTHORIZATION, format!("Bearer {}", token))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(read_json(res).await.as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn test_m2_contacts_conversations_messages() {
    let (pool, _guard) = setup_test_db().await;
    let app = build_router(test_state(pool));
    let (token, account_id, admin_id) = setup_admin_and_account(&app).await;

    // Create WebWidget inbox and API inbox
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/accounts/{}/inboxes", account_id))
                .header(header::AUTHORIZATION, format!("Bearer {}", token))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "name": "Widget", "channel": { "type": "web_widget" } }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let widget_inbox_id = read_json(res).await["id"].as_i64().unwrap() as i32;

    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/accounts/{}/inboxes", account_id))
                .header(header::AUTHORIZATION, format!("Bearer {}", token))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "name": "API", "channel": { "type": "api" } }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let api_inbox_id = read_json(res).await["id"].as_i64().unwrap() as i32;

    // Create two contacts & test duplicate email 422
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/accounts/{}/contacts", account_id))
                .header(header::AUTHORIZATION, format!("Bearer {}", token))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "name": "Alice", "email": "alice@example.com" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let c1_id = read_json(res).await["id"].as_i64().unwrap() as i32;

    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/accounts/{}/contacts", account_id))
                .header(header::AUTHORIZATION, format!("Bearer {}", token))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "name": "Alice Dup", "email": "ALICE@example.com" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);

    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/accounts/{}/contacts", account_id))
                .header(header::AUTHORIZATION, format!("Bearer {}", token))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "name": "Bob", "phone_number": "+15551234" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let c2_id = read_json(res).await["id"].as_i64().unwrap() as i32;

    // Create conversation on widget inbox
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/accounts/{}/conversations", account_id))
                .header(header::AUTHORIZATION, format!("Bearer {}", token))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "inbox_id": widget_inbox_id,
                        "contact_id": c2_id,
                        "message": { "content": "Hello from conv!" }
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let conv_json = read_json(res).await;
    let display_id = conv_json["display_id"].as_i64().unwrap() as i32;
    assert_eq!(display_id, 1);

    // Merge c2 into c1
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!(
                    "/api/v1/accounts/{}/actions/contact_merge",
                    account_id
                ))
                .header(header::AUTHORIZATION, format!("Bearer {}", token))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "base_contact_id": c1_id, "mergee_contact_id": c2_id }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(read_json(res).await["phone_number"], "+15551234");

    // Create message with echo_id + check message_type int, content_type & status strings
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!(
                    "/api/v1/accounts/{}/conversations/{}/messages",
                    account_id, display_id
                ))
                .header(header::AUTHORIZATION, format!("Bearer {}", token))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "content": "Agent reply",
                        "message_type": "outgoing",
                        "echo_id": "echo-123"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let msg_json = read_json(res).await;
    let msg_id = msg_json["id"].as_i64().unwrap() as i32;
    assert_eq!(msg_json["message_type"], 1);
    assert_eq!(msg_json["content_type"], "text");
    assert_eq!(msg_json["status"], "sent");
    assert_eq!(msg_json["echo_id"], "echo-123");

    // Status update on WebWidget inbox -> 403 Forbidden
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PATCH")
                .uri(format!(
                    "/api/v1/accounts/{}/conversations/{}/messages/{}",
                    account_id, display_id, msg_id
                ))
                .header(header::AUTHORIZATION, format!("Bearer {}", token))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(json!({ "status": "delivered" }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::FORBIDDEN);

    // Multipart attachment upload + unauthenticated download + soft-delete
    let boundary = "----FerrumTestBoundary";
    let multipart_body = format!(
        "--{b}\r\nContent-Disposition: form-data; name=\"content\"\r\n\r\nSee file\r\n--{b}\r\nContent-Disposition: form-data; name=\"attachments[]\"; filename=\"hello.txt\"\r\nContent-Type: text/plain\r\n\r\nhello attachment\r\n--{b}--\r\n",
        b = boundary
    );
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!(
                    "/api/v1/accounts/{}/conversations/{}/messages",
                    account_id, display_id
                ))
                .header(header::AUTHORIZATION, format!("Bearer {}", token))
                .header(
                    header::CONTENT_TYPE,
                    format!("multipart/form-data; boundary={}", boundary),
                )
                .body(Body::from(multipart_body))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let att_msg = read_json(res).await;
    let att_msg_id = att_msg["id"].as_i64().unwrap() as i32;
    let data_url = att_msg["attachments"][0]["data_url"]
        .as_str()
        .unwrap()
        .to_string();

    let dl_res = app
        .clone()
        .oneshot(Request::builder().uri(&data_url).body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(dl_res.status(), StatusCode::OK);
    let dl_bytes = dl_res.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(&dl_bytes[..], b"hello attachment");

    let del_res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri(format!(
                    "/api/v1/accounts/{}/conversations/{}/messages/{}",
                    account_id, display_id, att_msg_id
                ))
                .header(header::AUTHORIZATION, format!("Bearer {}", token))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(del_res.status(), StatusCode::OK);
    assert_eq!(
        read_json(del_res).await["content"],
        "This message was deleted"
    );

    // API inbox status update -> 200 OK
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/accounts/{}/conversations", account_id))
                .header(header::AUTHORIZATION, format!("Bearer {}", token))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "inbox_id": api_inbox_id,
                        "contact_id": c1_id,
                        "assignee_id": admin_id,
                        "message": { "content": "API msg" }
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let api_conv = read_json(res).await;
    let api_disp_id = api_conv["display_id"].as_i64().unwrap() as i32;
    let api_msg_id = api_conv["messages"][0]["id"].as_i64().unwrap() as i32;

    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PATCH")
                .uri(format!(
                    "/api/v1/accounts/{}/conversations/{}/messages/{}",
                    account_id, api_disp_id, api_msg_id
                ))
                .header(header::AUTHORIZATION, format!("Bearer {}", token))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(json!({ "status": "read" }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(read_json(res).await["status"], "read");
}

#[tokio::test]
async fn test_m2_public_inbox_and_widget_apis() {
    use hmac::{Hmac, Mac};
    use sha2::Sha256;

    let (pool, _guard) = setup_test_db().await;
    let app = build_router(test_state(pool));
    let (token, account_id, _) = setup_admin_and_account(&app).await;

    // Create WebWidget inbox with hmac_mandatory = true
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/accounts/{}/inboxes", account_id))
                .header(header::AUTHORIZATION, format!("Bearer {}", token))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "name": "HMAC Widget",
                        "channel": {
                            "type": "web_widget",
                            "hmac_mandatory": true,
                            "welcome_title": "Welcome!"
                        }
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let inbox = read_json(res).await;
    let website_token = inbox["website_token"].as_str().unwrap().to_string();
    let hmac_token = inbox["hmac_token"].as_str().unwrap().to_string();

    // Missing/invalid HMAC -> 401
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/public/api/v1/inboxes/{}/contacts", website_token))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "identifier": "user-42",
                        "identifier_hash": "badhash",
                        "name": "Customer"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);

    // Valid HMAC -> 200
    let mut mac = Hmac::<Sha256>::new_from_slice(hmac_token.as_bytes()).unwrap();
    mac.update(b"user-42");
    let valid_hash = hex::encode(mac.finalize().into_bytes());

    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/public/api/v1/inboxes/{}/contacts", website_token))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "identifier": "user-42",
                        "identifier_hash": valid_hash,
                        "name": "Customer"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let pub_contact = read_json(res).await;
    assert_eq!(pub_contact["hmac_verified"], true);
    let source_id = pub_contact["source_id"].as_str().unwrap().to_string();

    // Create public conversation, resolve it, then send incoming public message -> auto-reopen
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!(
                    "/public/api/v1/inboxes/{}/contacts/{}/conversations",
                    website_token, source_id
                ))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let display_id = read_json(res).await["display_id"].as_i64().unwrap() as i32;

    // Agent resolves conversation and adds a private note
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!(
                    "/api/v1/accounts/{}/conversations/{}/toggle_status",
                    account_id, display_id
                ))
                .header(header::AUTHORIZATION, format!("Bearer {}", token))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(json!({ "status": "resolved" }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);

    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!(
                    "/api/v1/accounts/{}/conversations/{}/messages",
                    account_id, display_id
                ))
                .header(header::AUTHORIZATION, format!("Bearer {}", token))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "content": "Internal secret note", "private": true }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);

    // Public incoming message reopens conversation
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!(
                    "/public/api/v1/inboxes/{}/contacts/{}/conversations/{}/messages",
                    website_token, source_id, display_id
                ))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(json!({ "content": "I am back!" }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);

    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!(
                    "/api/v1/accounts/{}/conversations/{}",
                    account_id, display_id
                ))
                .header(header::AUTHORIZATION, format!("Bearer {}", token))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(read_json(res).await["status"], "open");

    // Public list messages never includes private notes
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!(
                    "/public/api/v1/inboxes/{}/contacts/{}/conversations/{}/messages",
                    website_token, source_id, display_id
                ))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let pub_msgs = read_json(res).await;
    let arr = pub_msgs.as_array().unwrap();
    assert_eq!(arr.len(), 1);
    assert_eq!(arr[0]["content"], "I am back!");

    // Widget config + conversation + messages + set_user
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/widget/config")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "website_token": website_token }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let cfg = read_json(res).await;
    let auth_token = cfg["auth_token"].as_str().unwrap().to_string();

    // Missing X-Auth-Token -> 401
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/widget/conversations")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);

    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/widget/conversations")
                .header("X-Auth-Token", &auth_token)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "message": { "content": "Widget hello" } }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let wconv = read_json(res).await;
    assert_eq!(wconv["messages"][0]["content"], "Widget hello");

    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PATCH")
                .uri("/api/v1/widget/contact/set_user")
                .header("X-Auth-Token", &auth_token)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "identifier": "user-42",
                        "identifier_hash": valid_hash,
                        "name": "Verified User"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(read_json(res).await["hmac_verified"], true);
}

#[tokio::test]
async fn test_m2_gate2_rbac_and_validation_fixes() {
    let (pool, _guard) = setup_test_db().await;
    let app = build_router(test_state(pool));
    let (admin_token, account_id, _admin_id) = setup_admin_and_account(&app).await;

    // Create non-admin agent
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/accounts/{}/agents", account_id))
                .header(header::AUTHORIZATION, format!("Bearer {}", admin_token))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "name": "Restricted Agent",
                        "email": "restricted@ferrum.local",
                        "role": "agent",
                        "password": "agentpassword123"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let agent_id = read_json(res).await["id"].as_i64().unwrap() as i32;

    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/auth/sign_in")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "email": "restricted@ferrum.local",
                        "password": "agentpassword123"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let agent_token = read_json(res).await["token"].as_str().unwrap().to_string();

    // Create Inbox A (agent is NOT a member)
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/accounts/{}/inboxes", account_id))
                .header(header::AUTHORIZATION, format!("Bearer {}", admin_token))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "name": "Restricted Inbox",
                        "channel": { "type": "web_widget" }
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let inbox = read_json(res).await;
    let inbox_id = inbox["id"].as_i64().unwrap() as i32;
    let website_token = inbox["website_token"].as_str().unwrap().to_string();

    // Create two contacts
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/accounts/{}/contacts", account_id))
                .header(header::AUTHORIZATION, format!("Bearer {}", admin_token))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "name": "Alice", "email": "alice@example.com" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let contact_id = read_json(res).await["id"].as_i64().unwrap() as i32;

    // Test create_conversation tenant validation: invalid assignee_id & team_id -> 422
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/accounts/{}/conversations", account_id))
                .header(header::AUTHORIZATION, format!("Bearer {}", admin_token))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "inbox_id": inbox_id,
                        "contact_id": contact_id,
                        "assignee_id": 999999
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);

    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/accounts/{}/conversations", account_id))
                .header(header::AUTHORIZATION, format!("Bearer {}", admin_token))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "inbox_id": inbox_id,
                        "contact_id": contact_id,
                        "team_id": 999999
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);

    // Create valid conversation
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/accounts/{}/conversations", account_id))
                .header(header::AUTHORIZATION, format!("Bearer {}", admin_token))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "inbox_id": inbox_id,
                        "contact_id": contact_id,
                        "message": { "content": "Secret inbox message" }
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let display_id = read_json(res).await["id"].as_i64().unwrap() as i32;

    // 1. Non-admin agent NOT in inbox_members -> 403 on GET /inboxes/{id}
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/accounts/{}/inboxes/{}", account_id, inbox_id))
                .header(header::AUTHORIZATION, format!("Bearer {}", agent_token))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::FORBIDDEN);

    // 2. Non-admin agent NOT in inbox_members -> 403 on GET /conversations/{display_id}
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!(
                    "/api/v1/accounts/{}/conversations/{}",
                    account_id, display_id
                ))
                .header(header::AUTHORIZATION, format!("Bearer {}", agent_token))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::FORBIDDEN);

    // 3. Non-admin agent NOT in inbox_members -> 403 on POST /conversations/{display_id}/messages
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!(
                    "/api/v1/accounts/{}/conversations/{}/messages",
                    account_id, display_id
                ))
                .header(header::AUTHORIZATION, format!("Bearer {}", agent_token))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(json!({ "content": "Sneaky reply" }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::FORBIDDEN);

    // 4. Non-admin agent NOT in inbox_members -> 403 on GET /conversations/{display_id}/messages
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!(
                    "/api/v1/accounts/{}/conversations/{}/messages",
                    account_id, display_id
                ))
                .header(header::AUTHORIZATION, format!("Bearer {}", agent_token))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::FORBIDDEN);

    // 5. Non-admin agent -> 401 on DELETE /conversations/{display_id}
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri(format!(
                    "/api/v1/accounts/{}/conversations/{}",
                    account_id, display_id
                ))
                .header(header::AUTHORIZATION, format!("Bearer {}", agent_token))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert!(
        res.status() == StatusCode::UNAUTHORIZED || res.status() == StatusCode::FORBIDDEN
    );

    // Add agent to inbox_members -> now GET inbox, GET conversation, POST message succeed
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/accounts/{}/inbox_members", account_id))
                .header(header::AUTHORIZATION, format!("Bearer {}", admin_token))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "inbox_id": inbox_id, "user_ids": [agent_id] }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);

    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/accounts/{}/inboxes/{}", account_id, inbox_id))
                .header(header::AUTHORIZATION, format!("Bearer {}", agent_token))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);

    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!(
                    "/api/v1/accounts/{}/conversations/{}",
                    account_id, display_id
                ))
                .header(header::AUTHORIZATION, format!("Bearer {}", agent_token))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);

    // Even when in inbox_members, non-admin still cannot DELETE conversation
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri(format!(
                    "/api/v1/accounts/{}/conversations/{}",
                    account_id, display_id
                ))
                .header(header::AUTHORIZATION, format!("Bearer {}", agent_token))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert!(
        res.status() == StatusCode::UNAUTHORIZED || res.status() == StatusCode::FORBIDDEN
    );

    // Out-of-range integer message_type -> 422
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!(
                    "/api/v1/accounts/{}/conversations/{}/messages",
                    account_id, display_id
                ))
                .header(header::AUTHORIZATION, format!("Bearer {}", agent_token))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "content": "Bad type", "message_type": 99 }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);

    // Multipart upload with ".." in filename -> 200 AND download -> 200
    let boundary = "----FerrumTestBoundary";
    let multipart_body = format!(
        "--{b}\r\nContent-Disposition: form-data; name=\"content\"\r\n\r\nFile with dots\r\n\
         --{b}\r\nContent-Disposition: form-data; name=\"attachments[]\"; filename=\"report..v2.txt\"\r\nContent-Type: text/plain\r\n\r\nhello-dots\r\n\
         --{b}--\r\n",
        b = boundary
    );
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!(
                    "/api/v1/accounts/{}/conversations/{}/messages",
                    account_id, display_id
                ))
                .header(header::AUTHORIZATION, format!("Bearer {}", agent_token))
                .header(
                    header::CONTENT_TYPE,
                    format!("multipart/form-data; boundary={}", boundary),
                )
                .body(Body::from(multipart_body))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let msg_json = read_json(res).await;
    let data_url = msg_json["attachments"][0]["data_url"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(!data_url.contains(".."));

    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(&data_url)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);

    // Public inbox update_contact duplicate email -> 422
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/public/api/v1/inboxes/{}/contacts", website_token))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(json!({ "name": "Bob" }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let pub_source_id = read_json(res).await["source_id"].as_str().unwrap().to_string();

    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PATCH")
                .uri(format!(
                    "/public/api/v1/inboxes/{}/contacts/{}",
                    website_token, pub_source_id
                ))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "email": "alice@example.com" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);
}



// ============================================================================
// Milestone M3 Integration Tests
// ============================================================================

async fn setup_m3_admin_and_account(
    app: &axum::Router,
    email: &str,
) -> (String, i32, i32, String) {
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/auth/setup")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "name": "M3 Admin",
                        "email": email,
                        "password": "password123",
                        "account_name": "M3 Corp"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::CREATED);
    let body = read_json(res).await;
    let token = body["token"].as_str().unwrap().to_string();
    let user_id = body["user"]["id"].as_i64().unwrap() as i32;
    let account_id = body["user"]["account_id"].as_i64().unwrap() as i32;
    let pubsub_token = body["user"]["pubsub_token"].as_str().unwrap().to_string();
    (token, account_id, user_id, pubsub_token)
}

#[tokio::test]
async fn test_m3_websockets_cable_and_privacy() {
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message as TMsg;

    let (pool, _guard) = setup_test_db().await;
    let state = test_state(pool);
    let app = build_router(state);

    let (token, account_id, user_id, agent_pubsub) =
        setup_m3_admin_and_account(&app, "ws-admin@ferrum.test").await;

    // Create web_widget inbox
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/accounts/{}/inboxes", account_id))
                .header(header::AUTHORIZATION, format!("Bearer {}", token))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "name": "WS Widget",
                        "channel": { "type": "web_widget", "website_url": "https://example.com" }
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let inbox_json = read_json(res).await;
    let inbox_id = inbox_json["id"].as_i64().unwrap() as i32;
    let website_token = inbox_json["website_token"].as_str().unwrap().to_string();

    // Create Contact A and Contact B via public inbox API to get pubsub_tokens
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/public/api/v1/inboxes/{}/contacts", website_token))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(json!({ "name": "Contact A", "email": "ca@test.com" }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let ca_json = read_json(res).await;
    let ca_source = ca_json["source_id"].as_str().unwrap().to_string();
    let ca_pubsub = ca_json["pubsub_token"].as_str().unwrap().to_string();

    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/public/api/v1/inboxes/{}/contacts", website_token))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(json!({ "name": "Contact B", "email": "cb@test.com" }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let cb_json = read_json(res).await;
    let cb_source = cb_json["source_id"].as_str().unwrap().to_string();

    // Create Conv A & Conv B
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!(
                    "/public/api/v1/inboxes/{}/contacts/{}/conversations",
                    website_token, ca_source
                ))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(json!({}).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let conv_a_id = read_json(res).await["id"].as_i64().unwrap() as i32;

    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!(
                    "/public/api/v1/inboxes/{}/contacts/{}/conversations",
                    website_token, cb_source
                ))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(json!({}).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let conv_b_id = read_json(res).await["id"].as_i64().unwrap() as i32;

    // Start TCP server for real WS testing
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server_app = app.clone();
    let server_handle = tokio::spawn(async move {
        let _ = axum::serve(listener, server_app).await;
    });

    // 1. Invalid token on /cable -> reject_subscription
    let (mut bad_ws, _) =
        tokio_tungstenite::connect_async(format!("ws://{}/cable", addr))
            .await
            .unwrap();
    let welcome: Value =
        serde_json::from_str(&bad_ws.next().await.unwrap().unwrap().into_text().unwrap()).unwrap();
    assert_eq!(welcome["type"], "welcome");
    bad_ws
        .send(TMsg::Text(
            json!({
                "command": "subscribe",
                "identifier": json!({"channel":"RoomChannel","pubsub_token":"invalid-tok"}).to_string()
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();
    let rej: Value =
        serde_json::from_str(&bad_ws.next().await.unwrap().unwrap().into_text().unwrap()).unwrap();
    assert_eq!(rej["type"], "reject_subscription");
    drop(bad_ws);

    // 2. Connect Agent on /cable and Contact A on /ws
    let (mut agent_ws, _) =
        tokio_tungstenite::connect_async(format!("ws://{}/cable", addr))
            .await
            .unwrap();
    let _ = agent_ws.next().await; // welcome
    let agent_ident = json!({
        "channel": "RoomChannel",
        "pubsub_token": agent_pubsub,
        "account_id": account_id,
        "user_id": user_id
    })
    .to_string();
    agent_ws
        .send(TMsg::Text(
            json!({ "command": "subscribe", "identifier": agent_ident })
                .to_string()
                .into(),
        ))
        .await
        .unwrap();
    let conf: Value =
        serde_json::from_str(&agent_ws.next().await.unwrap().unwrap().into_text().unwrap())
            .unwrap();
    assert_eq!(conf["type"], "confirm_subscription");

    let (mut contact_ws, _) =
        tokio_tungstenite::connect_async(format!("ws://{}/ws", addr))
            .await
            .unwrap();
    let _ = contact_ws.next().await; // welcome
    let contact_ident = json!({
        "channel": "RoomChannel",
        "pubsub_token": ca_pubsub
    })
    .to_string();
    contact_ws
        .send(TMsg::Text(
            json!({ "command": "subscribe", "identifier": contact_ident })
                .to_string()
                .into(),
        ))
        .await
        .unwrap();
    let conf_c: Value =
        serde_json::from_str(&contact_ws.next().await.unwrap().unwrap().into_text().unwrap())
            .unwrap();
    assert_eq!(conf_c["type"], "confirm_subscription");

    // 3. Agent sends update_presence -> receives presence.update
    agent_ws
        .send(TMsg::Text(
            json!({
                "command": "message",
                "identifier": agent_ident,
                "data": json!({ "action": "update_presence" }).to_string()
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();
    let pres_frame: Value =
        serde_json::from_str(&agent_ws.next().await.unwrap().unwrap().into_text().unwrap())
            .unwrap();
    assert_eq!(pres_frame["message"]["event"], "presence.update");

    // 4. Send private note in Conv A -> Agent gets it (flattened!), Contact A does NOT
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!(
                    "/api/v1/accounts/{}/conversations/{}/messages",
                    account_id, conv_a_id
                ))
                .header(header::AUTHORIZATION, format!("Bearer {}", token))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "content": "Secret internal note", "private": true }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);

    // 5. Assign agent to Conv A -> Agent gets assignee.changed, Contact A does NOT
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!(
                    "/api/v1/accounts/{}/conversations/{}/assignments",
                    account_id, conv_a_id
                ))
                .header(header::AUTHORIZATION, format!("Bearer {}", token))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(json!({ "assignee_id": user_id }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);

    // 6. Send public message in Conv B -> Agent gets it, Contact A does NOT
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!(
                    "/api/v1/accounts/{}/conversations/{}/messages",
                    account_id, conv_b_id
                ))
                .header(header::AUTHORIZATION, format!("Bearer {}", token))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "content": "Hello Contact B", "private": false }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);

    // 7. Send public message in Conv A -> BOTH Agent and Contact A get it!
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!(
                    "/api/v1/accounts/{}/conversations/{}/messages",
                    account_id, conv_a_id
                ))
                .header(header::AUTHORIZATION, format!("Bearer {}", token))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "content": "Hello Contact A", "private": false }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);

    // Verify Contact A ONLY receives "Hello Contact A" (and possibly presence.update), NEVER private/assignee/Conv B
    let mut saw_public_a = false;
    for _ in 0..10 {
        let next_msg =
            tokio::time::timeout(std::time::Duration::from_millis(300), contact_ws.next()).await;
        match next_msg {
            Ok(Some(Ok(TMsg::Text(txt)))) => {
                let frame: Value = serde_json::from_str(&txt).unwrap();
                if let Some(ev) = frame["message"]["event"].as_str() {
                    assert_ne!(ev, "assignee.changed");
                    if ev == "message.created" {
                        let content = frame["message"]["data"]["content"].as_str().unwrap_or("");
                        assert_ne!(content, "Secret internal note");
                        assert_ne!(content, "Hello Contact B");
                        if content == "Hello Contact A" {
                            saw_public_a = true;
                            break;
                        }
                    }
                }
            }
            _ => break,
        }
    }
    assert!(saw_public_a, "Contact A did not receive flattened public message");

    // Verify Agent saw the flattened private note
    let mut saw_private_agent = false;
    for _ in 0..10 {
        let next_msg =
            tokio::time::timeout(std::time::Duration::from_millis(300), agent_ws.next()).await;
        match next_msg {
            Ok(Some(Ok(TMsg::Text(txt)))) => {
                let frame: Value = serde_json::from_str(&txt).unwrap();
                if frame["message"]["event"] == "message.created"
                    && frame["message"]["data"]["content"] == "Secret internal note"
                {
                    saw_private_agent = true;
                    break;
                }
            }
            _ => break,
        }
    }
    assert!(saw_private_agent, "Agent did not receive flattened private note");
    let _ = inbox_id;
    server_handle.abort();
}

#[tokio::test]
async fn test_m3_webhooks_automation_macros_attrs_bots() {
    use axum::{extract::State as AxumState, http::HeaderMap as AxumHeaders, routing::post, Json, Router as AxumRouter};
    use std::sync::Arc;
    use tokio::sync::Mutex;

    let (pool, _guard) = setup_test_db().await;
    let state = test_state(pool);
    let app = build_router(state);

    let (admin_token, account_id, _admin_id, _) =
        setup_m3_admin_and_account(&app, "m3-admin@ferrum.test").await;

    // Create a non-admin agent
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/accounts/{}/agents", account_id))
                .header(header::AUTHORIZATION, format!("Bearer {}", admin_token))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "name": "Regular Agent",
                        "email": "reg-agent@ferrum.test",
                        "password": "password123",
                        "role": "agent"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);

    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/auth/sign_in")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "email": "reg-agent@ferrum.test", "password": "password123" })
                        .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let agent_token = read_json(res).await["token"].as_str().unwrap().to_string();

    // Start local webhook receiver
    type HookStore = Arc<Mutex<Vec<(Option<String>, Value)>>>;
    let received: HookStore = Arc::new(Mutex::new(Vec::new()));
    let recv_clone = received.clone();
    let hook_app = AxumRouter::new()
        .route(
            "/hook",
            post(
                |AxumState(store): AxumState<HookStore>,
                 headers: AxumHeaders,
                 Json(body): Json<Value>| async move {
                    let sig = headers
                        .get("x-chatwoot-signature")
                        .and_then(|v| v.to_str().ok())
                        .map(String::from);
                    store.lock().await.push((sig, body));
                    StatusCode::OK
                },
            ),
        )
        .with_state(recv_clone);
    let hook_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let hook_addr = hook_listener.local_addr().unwrap();
    let hook_handle = tokio::spawn(async move {
        let _ = axum::serve(hook_listener, hook_app).await;
    });
    let hook_url = format!("http://{}/hook", hook_addr);

    // 1. Webhooks validation & CRUD
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/accounts/{}/webhooks", account_id))
                .header(header::AUTHORIZATION, format!("Bearer {}", admin_token))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "url": "ftp://invalid.com", "subscriptions": ["conversation_created"] }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);

    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/accounts/{}/webhooks", account_id))
                .header(header::AUTHORIZATION, format!("Bearer {}", admin_token))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "url": &hook_url, "subscriptions": ["totally_fake_event"] }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);

    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/accounts/{}/webhooks", account_id))
                .header(header::AUTHORIZATION, format!("Bearer {}", admin_token))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "url": &hook_url,
                        "subscriptions": ["conversation_created", "message_created"],
                        "secret": "whsec_test"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::CREATED);

    // Duplicate webhook URL -> 422
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/accounts/{}/webhooks", account_id))
                .header(header::AUTHORIZATION, format!("Bearer {}", admin_token))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "url": &hook_url, "subscriptions": ["conversation_created"] }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);

    // Create API inbox, Team, Contact
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/accounts/{}/inboxes", account_id))
                .header(header::AUTHORIZATION, format!("Bearer {}", admin_token))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "name": "API Inbox", "channel": { "type": "api" } }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let inbox_id = read_json(res).await["id"].as_i64().unwrap() as i32;

    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/accounts/{}/teams", account_id))
                .header(header::AUTHORIZATION, format!("Bearer {}", admin_token))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(json!({ "name": "Support Team" }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let team_id = read_json(res).await["id"].as_i64().unwrap() as i32;

    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/accounts/{}/contacts", account_id))
                .header(header::AUTHORIZATION, format!("Bearer {}", admin_token))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "name": "Customer One", "email": "c1@test.com" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let contact_id = read_json(res).await["id"].as_i64().unwrap() as i32;

    // 2. Automation Rule (inline on conversation_created)
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/accounts/{}/automation_rules", account_id))
                .header(header::AUTHORIZATION, format!("Bearer {}", admin_token))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "name": "Auto Triage",
                        "event_name": "conversation_created",
                        "conditions": [{ "attribute_key": "inbox_id", "filter_operator": "equal_to", "values": [inbox_id] }],
                        "actions": [
                            { "action_name": "assign_team", "action_params": [team_id] },
                            { "action_name": "add_label", "action_params": ["vip"] }
                        ]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::CREATED);

    // Create conversation -> immediately has team_id & label "vip"
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/accounts/{}/conversations", account_id))
                .header(header::AUTHORIZATION, format!("Bearer {}", admin_token))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "inbox_id": inbox_id, "contact_id": contact_id }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let conv = read_json(res).await;
    let display_id = conv["id"].as_i64().unwrap() as i32;
    assert_eq!(conv["meta"]["team"]["id"], team_id);
    assert!(conv["labels"].as_array().unwrap().iter().any(|l| l == "vip"));

    // Wait briefly for async webhook delivery
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    {
        let hooks = received.lock().await;
        assert!(
            hooks.iter().any(|(sig, b)| b["event"] == "conversation_created"
                && sig.as_deref().is_some_and(|s| s.starts_with("sha256="))),
            "Expected signed conversation_created webhook"
        );
    }

    // 3. Macros: non-admin global -> 403; admin global -> 201 + execute
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/accounts/{}/macros", account_id))
                .header(header::AUTHORIZATION, format!("Bearer {}", agent_token))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "name": "Global Macro",
                        "visibility": "global",
                        "actions": [{ "action_name": "resolve_conversation", "action_params": [] }]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::FORBIDDEN);

    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/accounts/{}/macros", account_id))
                .header(header::AUTHORIZATION, format!("Bearer {}", admin_token))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "name": "Resolve Macro",
                        "visibility": "global",
                        "actions": [{ "action_name": "resolve_conversation", "action_params": [] }]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::CREATED);
    let macro_id = read_json(res).await["payload"]["id"].as_i64().unwrap();

    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!(
                    "/api/v1/accounts/{}/macros/{}/execute",
                    account_id, macro_id
                ))
                .header(header::AUTHORIZATION, format!("Bearer {}", agent_token))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "conversation_ids": [display_id] }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);

    // 4. Custom Attribute Definitions
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!(
                    "/api/v1/accounts/{}/custom_attribute_definitions",
                    account_id
                ))
                .header(header::AUTHORIZATION, format!("Bearer {}", admin_token))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "attribute_display_name": "Plan Tier",
                        "attribute_key": "plan_tier",
                        "attribute_display_type": "list",
                        "attribute_model": "contact_attribute",
                        "attribute_values": ["free", "pro"]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::CREATED);

    // Duplicate -> 422
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!(
                    "/api/v1/accounts/{}/custom_attribute_definitions",
                    account_id
                ))
                .header(header::AUTHORIZATION, format!("Bearer {}", admin_token))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "attribute_display_name": "Plan Tier Dup",
                        "attribute_key": "plan_tier",
                        "attribute_model": "contact_attribute"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);

    // 5. Agent Bots & BOT_ACCESSIBLE_ENDPOINTS
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/accounts/{}/agent_bots", account_id))
                .header(header::AUTHORIZATION, format!("Bearer {}", admin_token))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "name": "Triage Bot", "description": "Auto responder" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::CREATED);
    let bot_token = read_json(res).await["access_token"]
        .as_str()
        .unwrap()
        .to_string();

    // Bot allowed to POST message
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!(
                    "/api/v1/accounts/{}/conversations/{}/messages",
                    account_id, display_id
                ))
                .header(header::AUTHORIZATION, format!("Bearer {}", bot_token))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "content": "Hello from AgentBot!" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let bot_msg = read_json(res).await;
    assert_eq!(bot_msg["sender"]["type"], "agent_bot");

    // Bot forbidden (401) on GET /agents and GET /inboxes
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri(format!("/api/v1/accounts/{}/agents", account_id))
                .header(header::AUTHORIZATION, format!("Bearer {}", bot_token))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);

    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri(format!("/api/v1/accounts/{}/inboxes", account_id))
                .header(header::AUTHORIZATION, format!("Bearer {}", bot_token))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);

    hook_handle.abort();
}

#[tokio::test]
async fn test_m3_reports_v2_and_help_center() {
    let (pool, _guard) = setup_test_db().await;
    let state = test_state(pool);
    let app = build_router(state);

    let (admin_token, account_id, _, _) =
        setup_m3_admin_and_account(&app, "rep-admin@ferrum.test").await;

    // Create non-admin agent
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/accounts/{}/agents", account_id))
                .header(header::AUTHORIZATION, format!("Bearer {}", admin_token))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "name": "Agent",
                        "email": "rep-agent@ferrum.test",
                        "password": "password123",
                        "role": "agent"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);

    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/auth/sign_in")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "email": "rep-agent@ferrum.test", "password": "password123" })
                        .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let agent_token = read_json(res).await["token"].as_str().unwrap().to_string();

    // Create inbox + contact + conversation + message + resolve
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/accounts/{}/inboxes", account_id))
                .header(header::AUTHORIZATION, format!("Bearer {}", admin_token))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "name": "Rep Inbox", "channel": { "type": "api" } }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let inbox_id = read_json(res).await["id"].as_i64().unwrap() as i32;

    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/accounts/{}/contacts", account_id))
                .header(header::AUTHORIZATION, format!("Bearer {}", admin_token))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(json!({ "name": "Rep Contact" }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let contact_id = read_json(res).await["id"].as_i64().unwrap() as i32;

    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/accounts/{}/conversations", account_id))
                .header(header::AUTHORIZATION, format!("Bearer {}", admin_token))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "inbox_id": inbox_id,
                        "contact_id": contact_id,
                        "message": { "content": "First reply" }
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let display_id = read_json(res).await["id"].as_i64().unwrap() as i32;

    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!(
                    "/api/v1/accounts/{}/conversations/{}/toggle_status",
                    account_id, display_id
                ))
                .header(header::AUTHORIZATION, format!("Bearer {}", admin_token))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(json!({ "status": "resolved" }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);

    // Non-admin agent -> 401
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri(format!("/api/v2/accounts/{}/reports/summary", account_id))
                .header(header::AUTHORIZATION, format!("Bearer {}", agent_token))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);

    // Admin summary -> resolutions_count >= 1
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri(format!("/api/v2/accounts/{}/reports/summary", account_id))
                .header(header::AUTHORIZATION, format!("Bearer {}", admin_token))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let summary = read_json(res).await;
    assert!(summary["conversations_count"].as_i64().unwrap() >= 1);
    assert!(summary["resolutions_count"].as_i64().unwrap() >= 1);

    // Timeseries & invalid metric -> 422
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri(format!(
                    "/api/v2/accounts/{}/reports?metric=conversations_count&group_by=day",
                    account_id
                ))
                .header(header::AUTHORIZATION, format!("Bearer {}", admin_token))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert!(read_json(res).await.is_array());

    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri(format!(
                    "/api/v2/accounts/{}/reports?metric=bogus_metric",
                    account_id
                ))
                .header(header::AUTHORIZATION, format!("Bearer {}", admin_token))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);

    // CSV export
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri(format!(
                    "/api/v2/accounts/{}/reports/conversations",
                    account_id
                ))
                .header(header::AUTHORIZATION, format!("Bearer {}", admin_token))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert!(res
        .headers()
        .get(header::CONTENT_TYPE)
        .unwrap()
        .to_str()
        .unwrap()
        .contains("text/csv"));

    // Help Center CRUD + Public /hc/{slug}
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/accounts/{}/portals", account_id))
                .header(header::AUTHORIZATION, format!("Bearer {}", admin_token))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "name": "Ferrum Docs", "slug": "ferrum-docs" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::CREATED);

    // Duplicate portal slug -> 422
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/accounts/{}/portals", account_id))
                .header(header::AUTHORIZATION, format!("Bearer {}", admin_token))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "name": "Ferrum Docs 2", "slug": "ferrum-docs" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);

    // Create category
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!(
                    "/api/v1/accounts/{}/portals/ferrum-docs/categories",
                    account_id
                ))
                .header(header::AUTHORIZATION, format!("Bearer {}", admin_token))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "name": "Getting Started", "slug": "getting-started", "locale": "en" })
                        .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::CREATED);
    let cat_id = read_json(res).await["payload"]["id"].as_i64().unwrap();

    // Create draft article
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!(
                    "/api/v1/accounts/{}/portals/ferrum-docs/articles",
                    account_id
                ))
                .header(header::AUTHORIZATION, format!("Bearer {}", admin_token))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "title": "Quickstart Guide",
                        "slug": "quickstart",
                        "content": "Welcome to Ferrum!",
                        "status": "draft",
                        "category_id": cat_id
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::CREATED);
    let art_id = read_json(res).await["payload"]["id"].as_i64().unwrap();

    // Public draft article -> 404
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/hc/ferrum-docs/articles/quickstart")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::NOT_FOUND);

    // Publish article -> 200
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PATCH")
                .uri(format!(
                    "/api/v1/accounts/{}/portals/ferrum-docs/articles/{}",
                    account_id, art_id
                ))
                .header(header::AUTHORIZATION, format!("Bearer {}", admin_token))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(json!({ "status": "published" }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);

    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/hc/ferrum-docs/articles/quickstart")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let html = String::from_utf8(res.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap();
    assert!(html.contains("Quickstart Guide"));
    assert!(html.contains("Welcome to Ferrum!"));

    // Public portal -> 200
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/hc/ferrum-docs")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let portal_html =
        String::from_utf8(res.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap();
    assert!(portal_html.contains("Ferrum Docs"));
}
