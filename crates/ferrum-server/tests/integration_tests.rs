use axum::{
    body::Body,
    http::{header, Request, StatusCode},
};
use ferrum_core::{config::Config, db, ws::WsEvent};
use ferrum_server::{build_router, state::AppState};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use sqlx::postgres::PgPoolOptions;
use sqlx::PgPool;
use tokio::sync::broadcast;
use tower::ServiceExt;

static TEST_DB_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

async fn setup_test_db() -> (PgPool, tokio::sync::MutexGuard<'static, ()>) {
    let guard = TEST_DB_LOCK.lock().await;
    let base_url = std::env::var("TEST_ADMIN_DATABASE_URL")
        .unwrap_or_else(|_| "postgres://ferrum:ferrum@localhost:5432/postgres".to_string());
    let test_db_url = std::env::var("TEST_DATABASE_URL")
        .unwrap_or_else(|_| "postgres://ferrum:ferrum@localhost:5432/ferrum_test".to_string());

    let admin_pool = PgPoolOptions::new()
        .max_connections(2)
        .connect(&base_url)
        .await
        .expect("Failed to connect to Postgres admin DB");

    let exists: Option<i32> =
        sqlx::query_scalar("SELECT 1 FROM pg_database WHERE datname = 'ferrum_test'")
            .fetch_optional(&admin_pool)
            .await
            .unwrap();
    if exists.is_none() {
        sqlx::query("CREATE DATABASE ferrum_test")
            .execute(&admin_pool)
            .await
            .expect("Failed to create ferrum_test database");
    }
    admin_pool.close().await;

    let pool = db::init_pool(&test_db_url)
        .await
        .expect("Failed to initialize test DB and run migrations");

    sqlx::query("TRUNCATE TABLE accounts, users, access_tokens, portals, tags RESTART IDENTITY CASCADE")
        .execute(&pool)
        .await
        .expect("Failed to truncate test tables");
    sqlx::query("DROP SEQUENCE IF EXISTS conv_dpid_seq_1, camp_dpid_seq_1")
        .execute(&pool)
        .await
        .expect("Failed to drop test sequences");

    (pool, guard)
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
