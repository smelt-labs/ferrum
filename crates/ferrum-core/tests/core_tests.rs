use axum::http::StatusCode;
use axum::response::IntoResponse;
use ferrum_core::config::Config;
use ferrum_core::error::AppError;
use ferrum_core::models::user::{Availability, UserRole};
use ferrum_core::ws::WsEvent;
use serde_json::json;

#[test]
fn test_config_defaults() {
    let cfg = Config::from_env().expect("Config::from_env should succeed");
    assert!(!cfg.host.is_empty());
    assert!(cfg.port > 0);
    assert!(!cfg.database_url.is_empty());
    assert!(!cfg.jwt_secret.is_empty());
    assert!(!cfg.upload_dir.is_empty());
}

#[test]
fn test_app_error_into_response_status_codes() {
    assert_eq!(
        AppError::Unauthorized("nope".into()).into_response().status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        AppError::Forbidden("nope".into()).into_response().status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        AppError::BadRequest("bad".into()).into_response().status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        AppError::NotFound("missing".into()).into_response().status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        AppError::Conflict("dup".into()).into_response().status(),
        StatusCode::CONFLICT
    );
    assert_eq!(
        AppError::UnprocessableEntity("invalid".into())
            .into_response()
            .status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
}

#[test]
fn test_user_role_and_availability_conversions() {
    assert_eq!(UserRole::from_i32(0), UserRole::Agent);
    assert_eq!(UserRole::from_i32(1), UserRole::Administrator);
    assert_eq!(UserRole::from_str_opt("administrator"), Some(UserRole::Administrator));
    assert_eq!(UserRole::from_str_opt("agent"), Some(UserRole::Agent));
    assert_eq!(UserRole::from_str_opt("unknown"), None);

    assert_eq!(Availability::from_i32(0), Availability::Online);
    assert_eq!(Availability::from_i32(1), Availability::Offline);
    assert_eq!(Availability::from_i32(2), Availability::Busy);
    assert_eq!(Availability::from_str_opt("busy"), Some(Availability::Busy));
    assert_eq!(Availability::from_str_opt("invalid"), None);
}

#[test]
fn test_ws_event_serialization() {
    let ev = WsEvent::new("message.created", json!({ "id": 42, "content": "hello" }));
    let serialized = serde_json::to_value(&ev).unwrap();
    assert_eq!(serialized["event"], "message.created");
    assert_eq!(serialized["data"]["id"], 42);
    assert_eq!(serialized["data"]["content"], "hello");
}
