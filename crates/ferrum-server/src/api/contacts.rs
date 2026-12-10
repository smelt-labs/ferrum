use crate::api::auth::{ensure_account_member, AuthUser};
use crate::api::labels::{get_entity_labels, sync_entity_labels};
use crate::services::webhooks;
use crate::state::AppState;
use axum::{
    extract::{Path, Query, State},
    routing::{delete, get, post},
    Json, Router,
};
use ferrum_core::{
    error::{AppError, AppResult},
    models::contact::{Contact, ContactInbox, ContactInboxView, ContactView, Note},
    ws::WsEvent,
};
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::{PgPool, Postgres, QueryBuilder};

pub fn router() -> Router<AppState> {
    Router::new()
        .route(
            "/api/v1/accounts/{account_id}/contacts",
            get(list_contacts).post(create_contact),
        )
        .route(
            "/api/v1/accounts/{account_id}/contacts/search",
            get(search_contacts),
        )
        .route(
            "/api/v1/accounts/{account_id}/contacts/filter",
            post(filter_contacts),
        )
        .route(
            "/api/v1/accounts/{account_id}/contacts/{id}",
            get(get_contact).patch(update_contact).delete(delete_contact),
        )
        .route(
            "/api/v1/accounts/{account_id}/actions/contact_merge",
            post(merge_contacts),
        )
        .route(
            "/api/v1/accounts/{account_id}/contacts/{contact_id}/notes",
            get(list_notes).post(create_note),
        )
        .route(
            "/api/v1/accounts/{account_id}/contacts/{contact_id}/notes/{id}",
            delete(delete_note),
        )
        .route(
            "/api/v1/accounts/{account_id}/contacts/{contact_id}/labels",
            get(get_contact_labels).post(update_contact_labels),
        )
        .route(
            "/api/v1/accounts/{account_id}/contacts/{contact_id}/contact_inboxes",
            post(create_contact_inbox),
        )
}

const CONTACTS_PER_PAGE: i64 = 15;

fn map_unique_err(err: sqlx::Error) -> AppError {
    if let sqlx::Error::Database(db_err) = &err {
        if db_err.code().as_deref() == Some("23505") {
            return AppError::UnprocessableEntity(
                "Email or identifier has already been taken".to_string(),
            );
        }
    }
    AppError::Database(err)
}

fn normalize_opt_str(s: Option<String>, lowercase: bool) -> Option<String> {
    s.and_then(|v| {
        let t = v.trim().to_string();
        if t.is_empty() {
            None
        } else if lowercase {
            Some(t.to_lowercase())
        } else {
            Some(t)
        }
    })
}

async fn fetch_contact_inboxes(db: &PgPool, contact_id: i32) -> AppResult<Vec<ContactInboxView>> {
    let rows = sqlx::query_as::<_, ContactInbox>(
        "SELECT * FROM contact_inboxes WHERE contact_id = $1 ORDER BY id ASC",
    )
    .bind(contact_id)
    .fetch_all(db)
    .await?;

    Ok(rows
        .into_iter()
        .map(|ci| ContactInboxView {
            source_id: ci.source_id,
            pubsub_token: ci.pubsub_token,
            hmac_verified: ci.hmac_verified,
            inbox_id: ci.inbox_id,
        })
        .collect())
}

pub async fn build_contact_view(db: &PgPool, contact: Contact) -> AppResult<ContactView> {
    let inboxes = fetch_contact_inboxes(db, contact.id).await?;
    Ok(ContactView::from_contact(contact, inboxes))
}

async fn build_contact_views(db: &PgPool, contacts: Vec<Contact>) -> AppResult<Vec<ContactView>> {
    let mut views = Vec::with_capacity(contacts.len());
    for c in contacts {
        views.push(build_contact_view(db, c).await?);
    }
    Ok(views)
}

#[derive(Debug, Deserialize)]
struct ListContactsQuery {
    page: Option<i64>,
    sort: Option<String>,
}

async fn list_contacts(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(account_id): Path<i32>,
    Query(query): Query<ListContactsQuery>,
) -> AppResult<Json<Value>> {
    ensure_account_member(&state.db, auth.user.id, account_id).await?;

    let page = query.page.unwrap_or(1).max(1);
    let offset = (page - 1) * CONTACTS_PER_PAGE;

    let order_by = match query.sort.as_deref() {
        Some("name") => "name ASC, id ASC",
        Some("-name") => "name DESC, id DESC",
        Some("email") => "email ASC NULLS LAST, id ASC",
        Some("-email") => "email DESC NULLS LAST, id DESC",
        Some("created_at") => "created_at ASC, id ASC",
        Some("-created_at") => "created_at DESC, id DESC",
        _ => "last_activity_at DESC NULLS LAST, id DESC",
    };

    let total: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM contacts WHERE account_id = $1")
        .bind(account_id)
        .fetch_one(&state.db)
        .await?;

    let sql = format!(
        "SELECT * FROM contacts WHERE account_id = $1 ORDER BY {} LIMIT $2 OFFSET $3",
        order_by
    );
    let rows = sqlx::query_as::<_, Contact>(&sql)
        .bind(account_id)
        .bind(CONTACTS_PER_PAGE)
        .bind(offset)
        .fetch_all(&state.db)
        .await?;

    let payload = build_contact_views(&state.db, rows).await?;

    Ok(Json(json!({
        "meta": {
            "count": total,
            "current_page": page
        },
        "payload": payload
    })))
}

#[derive(Debug, Deserialize)]
struct CreateContactRequest {
    name: Option<String>,
    middle_name: Option<String>,
    last_name: Option<String>,
    email: Option<String>,
    phone_number: Option<String>,
    identifier: Option<String>,
    location: Option<String>,
    country_code: Option<String>,
    blocked: Option<bool>,
    custom_attributes: Option<Value>,
    additional_attributes: Option<Value>,
    inbox_id: Option<i32>,
    source_id: Option<String>,
}

async fn create_contact(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(account_id): Path<i32>,
    Json(payload): Json<CreateContactRequest>,
) -> AppResult<Json<ContactView>> {
    ensure_account_member(&state.db, auth.user.id, account_id).await?;

    let name = payload.name.unwrap_or_default().trim().to_string();
    let email = normalize_opt_str(payload.email, true);
    let phone_number = normalize_opt_str(payload.phone_number, false);
    let identifier = normalize_opt_str(payload.identifier, false);

    let mut tx = state.db.begin().await?;

    if let Some(inbox_id) = payload.inbox_id {
        let exists: Option<i32> =
            sqlx::query_scalar("SELECT id FROM inboxes WHERE id = $1 AND account_id = $2")
                .bind(inbox_id)
                .bind(account_id)
                .fetch_optional(&mut *tx)
                .await?;
        if exists.is_none() {
            return Err(AppError::NotFound("Inbox not found".to_string()));
        }
    }

    let contact = sqlx::query_as::<_, Contact>(
        r#"
        INSERT INTO contacts (
            name, middle_name, last_name, email, phone_number, identifier,
            location, country_code, blocked, custom_attributes, additional_attributes,
            account_id, last_activity_at
        )
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, NOW())
        RETURNING *
        "#,
    )
    .bind(name)
    .bind(payload.middle_name.as_deref())
    .bind(payload.last_name.as_deref())
    .bind(email.as_deref())
    .bind(phone_number.as_deref())
    .bind(identifier.as_deref())
    .bind(payload.location.as_deref())
    .bind(payload.country_code.as_deref())
    .bind(payload.blocked.unwrap_or(false))
    .bind(payload.custom_attributes.unwrap_or_else(|| json!({})))
    .bind(payload.additional_attributes.unwrap_or_else(|| json!({})))
    .bind(account_id)
    .fetch_one(&mut *tx)
    .await
    .map_err(map_unique_err)?;

    if let Some(inbox_id) = payload.inbox_id {
        let source_id = payload
            .source_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string())
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());

        sqlx::query(
            r#"
            INSERT INTO contact_inboxes (contact_id, inbox_id, source_id)
            VALUES ($1, $2, $3)
            ON CONFLICT (inbox_id, source_id) DO NOTHING
            "#,
        )
        .bind(contact.id)
        .bind(inbox_id)
        .bind(source_id)
        .execute(&mut *tx)
        .await?;
    }

    tx.commit().await?;

    let view = build_contact_view(&state.db, contact).await?;
    let _ = state.tx.send(WsEvent::new(
        "contact.created",
        json!({ "account_id": account_id, "contact": &view }),
    ));
    webhooks::dispatch_event(
        &state,
        account_id,
        None,
        "contact_created",
        serde_json::to_value(&view).unwrap_or_default(),
    );

    Ok(Json(view))
}

#[derive(Debug, Deserialize)]
struct SearchContactsQuery {
    q: Option<String>,
    page: Option<i64>,
}

async fn search_contacts(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(account_id): Path<i32>,
    Query(query): Query<SearchContactsQuery>,
) -> AppResult<Json<Value>> {
    ensure_account_member(&state.db, auth.user.id, account_id).await?;

    let page = query.page.unwrap_or(1).max(1);
    let offset = (page - 1) * CONTACTS_PER_PAGE;
    let q = query.q.unwrap_or_default().trim().to_string();

    if q.is_empty() {
        let total: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM contacts WHERE account_id = $1")
            .bind(account_id)
            .fetch_one(&state.db)
            .await?;
        let rows = sqlx::query_as::<_, Contact>(
            "SELECT * FROM contacts WHERE account_id = $1 ORDER BY last_activity_at DESC NULLS LAST, id DESC LIMIT $2 OFFSET $3",
        )
        .bind(account_id)
        .bind(CONTACTS_PER_PAGE)
        .bind(offset)
        .fetch_all(&state.db)
        .await?;
        let payload = build_contact_views(&state.db, rows).await?;
        return Ok(Json(json!({
            "meta": { "count": total, "current_page": page },
            "payload": payload
        })));
    }

    let pattern = format!("%{}%", q);
    let total: i64 = sqlx::query_scalar(
        r#"
        SELECT COUNT(*) FROM contacts
        WHERE account_id = $1
          AND (name ILIKE $2 OR email ILIKE $2 OR phone_number ILIKE $2 OR identifier ILIKE $2)
        "#,
    )
    .bind(account_id)
    .bind(&pattern)
    .fetch_one(&state.db)
    .await?;

    let rows = sqlx::query_as::<_, Contact>(
        r#"
        SELECT * FROM contacts
        WHERE account_id = $1
          AND (name ILIKE $2 OR email ILIKE $2 OR phone_number ILIKE $2 OR identifier ILIKE $2)
        ORDER BY last_activity_at DESC NULLS LAST, id DESC
        LIMIT $3 OFFSET $4
        "#,
    )
    .bind(account_id)
    .bind(&pattern)
    .bind(CONTACTS_PER_PAGE)
    .bind(offset)
    .fetch_all(&state.db)
    .await?;

    let payload = build_contact_views(&state.db, rows).await?;

    Ok(Json(json!({
        "meta": {
            "count": total,
            "current_page": page
        },
        "payload": payload
    })))
}

#[derive(Debug, Deserialize)]
struct FilterCondition {
    attribute_key: String,
    filter_operator: String,
    values: Option<Vec<Value>>,
    query_operator: Option<String>,
}

#[derive(Debug, Deserialize)]
struct FilterContactsRequest {
    payload: Vec<FilterCondition>,
    page: Option<i64>,
}

fn push_filter_condition<'a>(qb: &mut QueryBuilder<'a, Postgres>, cond: &'a FilterCondition) {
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

    let is_standard_text = matches!(
        key,
        "name" | "email" | "phone_number" | "identifier" | "country_code" | "location"
    );

    if key == "blocked" {
        let bool_val = first_val == "true";
        match op.as_str() {
            "not_equal_to" => {
                qb.push("blocked != ");
                qb.push_bind(bool_val);
            }
            _ => {
                qb.push("blocked = ");
                qb.push_bind(bool_val);
            }
        }
        return;
    }

    let col_expr = if is_standard_text {
        key.to_string()
    } else {
        // Safe: bound as parameter in custom_attributes->>$key
        String::new()
    };

    if is_standard_text {
        match op.as_str() {
            "equal_to" => {
                qb.push(format!("LOWER(COALESCE({}, '')) = LOWER(", col_expr));
                qb.push_bind(first_val);
                qb.push(")");
            }
            "not_equal_to" => {
                qb.push(format!("LOWER(COALESCE({}, '')) != LOWER(", col_expr));
                qb.push_bind(first_val);
                qb.push(")");
            }
            "contains" => {
                qb.push(format!("COALESCE({}, '') ILIKE ", col_expr));
                qb.push_bind(format!("%{}%", first_val));
            }
            "does_not_contain" => {
                qb.push(format!("COALESCE({}, '') NOT ILIKE ", col_expr));
                qb.push_bind(format!("%{}%", first_val));
            }
            "is_present" => {
                qb.push(format!("({} IS NOT NULL AND {} <> '')", col_expr, col_expr));
            }
            "is_not_present" => {
                qb.push(format!("({} IS NULL OR {} = '')", col_expr, col_expr));
            }
            _ => {
                qb.push("TRUE");
            }
        }
    } else {
        match op.as_str() {
            "equal_to" => {
                qb.push("LOWER(COALESCE(custom_attributes->>");
                qb.push_bind(key.to_string());
                qb.push(", '')) = LOWER(");
                qb.push_bind(first_val);
                qb.push(")");
            }
            "not_equal_to" => {
                qb.push("LOWER(COALESCE(custom_attributes->>");
                qb.push_bind(key.to_string());
                qb.push(", '')) != LOWER(");
                qb.push_bind(first_val);
                qb.push(")");
            }
            "contains" => {
                qb.push("COALESCE(custom_attributes->>");
                qb.push_bind(key.to_string());
                qb.push(", '') ILIKE ");
                qb.push_bind(format!("%{}%", first_val));
            }
            "does_not_contain" => {
                qb.push("COALESCE(custom_attributes->>");
                qb.push_bind(key.to_string());
                qb.push(", '') NOT ILIKE ");
                qb.push_bind(format!("%{}%", first_val));
            }
            "is_present" => {
                qb.push("(custom_attributes ?");
                qb.push_bind(key.to_string());
                qb.push(" AND custom_attributes->>");
                qb.push_bind(key.to_string());
                qb.push(" <> '')");
            }
            "is_not_present" => {
                qb.push("(NOT (custom_attributes ?");
                qb.push_bind(key.to_string());
                qb.push(") OR custom_attributes->>");
                qb.push_bind(key.to_string());
                qb.push(" = '')");
            }
            _ => {
                qb.push("TRUE");
            }
        }
    }
}

async fn filter_contacts(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(account_id): Path<i32>,
    Json(body): Json<FilterContactsRequest>,
) -> AppResult<Json<Value>> {
    ensure_account_member(&state.db, auth.user.id, account_id).await?;

    let page = body.page.unwrap_or(1).max(1);
    let offset = (page - 1) * CONTACTS_PER_PAGE;

    let mut count_qb: QueryBuilder<'_, Postgres> =
        QueryBuilder::new("SELECT COUNT(*) FROM contacts WHERE account_id = ");
    count_qb.push_bind(account_id);

    let mut data_qb: QueryBuilder<'_, Postgres> =
        QueryBuilder::new("SELECT * FROM contacts WHERE account_id = ");
    data_qb.push_bind(account_id);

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
            push_filter_condition(&mut count_qb, cond);
            push_filter_condition(&mut data_qb, cond);
        }

        count_qb.push(")");
        data_qb.push(")");
    }

    data_qb.push(" ORDER BY last_activity_at DESC NULLS LAST, id DESC LIMIT ");
    data_qb.push_bind(CONTACTS_PER_PAGE);
    data_qb.push(" OFFSET ");
    data_qb.push_bind(offset);

    let total: i64 = count_qb.build_query_scalar().fetch_one(&state.db).await?;
    let rows: Vec<Contact> = data_qb.build_query_as().fetch_all(&state.db).await?;
    let payload = build_contact_views(&state.db, rows).await?;

    Ok(Json(json!({
        "meta": {
            "count": total,
            "current_page": page
        },
        "payload": payload
    })))
}

async fn get_contact(
    State(state): State<AppState>,
    auth: AuthUser,
    Path((account_id, id)): Path<(i32, i32)>,
) -> AppResult<Json<ContactView>> {
    ensure_account_member(&state.db, auth.user.id, account_id).await?;

    let contact = sqlx::query_as::<_, Contact>(
        "SELECT * FROM contacts WHERE id = $1 AND account_id = $2",
    )
    .bind(id)
    .bind(account_id)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| AppError::NotFound("Contact not found".to_string()))?;

    let view = build_contact_view(&state.db, contact).await?;
    Ok(Json(view))
}

#[derive(Debug, Deserialize)]
struct UpdateContactRequest {
    name: Option<String>,
    middle_name: Option<String>,
    last_name: Option<String>,
    email: Option<String>,
    phone_number: Option<String>,
    identifier: Option<String>,
    location: Option<String>,
    country_code: Option<String>,
    blocked: Option<bool>,
    custom_attributes: Option<Value>,
    additional_attributes: Option<Value>,
}

async fn update_contact(
    State(state): State<AppState>,
    auth: AuthUser,
    Path((account_id, id)): Path<(i32, i32)>,
    Json(payload): Json<UpdateContactRequest>,
) -> AppResult<Json<ContactView>> {
    ensure_account_member(&state.db, auth.user.id, account_id).await?;

    let existing = sqlx::query_as::<_, Contact>(
        "SELECT * FROM contacts WHERE id = $1 AND account_id = $2",
    )
    .bind(id)
    .bind(account_id)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| AppError::NotFound("Contact not found".to_string()))?;

    let new_name = payload
        .name
        .map(|s| s.trim().to_string())
        .unwrap_or(existing.name);
    let new_email = if payload.email.is_some() {
        normalize_opt_str(payload.email, true)
    } else {
        existing.email
    };
    let new_phone = if payload.phone_number.is_some() {
        normalize_opt_str(payload.phone_number, false)
    } else {
        existing.phone_number
    };
    let new_identifier = if payload.identifier.is_some() {
        normalize_opt_str(payload.identifier, false)
    } else {
        existing.identifier
    };

    let updated = sqlx::query_as::<_, Contact>(
        r#"
        UPDATE contacts
        SET name = $1,
            middle_name = $2,
            last_name = $3,
            email = $4,
            phone_number = $5,
            identifier = $6,
            location = $7,
            country_code = $8,
            blocked = $9,
            custom_attributes = $10,
            additional_attributes = $11,
            updated_at = NOW()
        WHERE id = $12 AND account_id = $13
        RETURNING *
        "#,
    )
    .bind(new_name)
    .bind(payload.middle_name.or(existing.middle_name))
    .bind(payload.last_name.or(existing.last_name))
    .bind(new_email)
    .bind(new_phone)
    .bind(new_identifier)
    .bind(payload.location.or(existing.location))
    .bind(payload.country_code.or(existing.country_code))
    .bind(payload.blocked.unwrap_or(existing.blocked))
    .bind(payload.custom_attributes.unwrap_or(existing.custom_attributes))
    .bind(
        payload
            .additional_attributes
            .unwrap_or(existing.additional_attributes),
    )
    .bind(id)
    .bind(account_id)
    .fetch_one(&state.db)
    .await
    .map_err(map_unique_err)?;

    let view = build_contact_view(&state.db, updated).await?;
    let _ = state.tx.send(WsEvent::new(
        "contact.updated",
        json!({ "account_id": account_id, "contact": &view }),
    ));
    webhooks::dispatch_event(
        &state,
        account_id,
        None,
        "contact_updated",
        serde_json::to_value(&view).unwrap_or_default(),
    );

    Ok(Json(view))
}

async fn delete_contact(
    State(state): State<AppState>,
    auth: AuthUser,
    Path((account_id, id)): Path<(i32, i32)>,
) -> AppResult<Json<Value>> {
    ensure_account_member(&state.db, auth.user.id, account_id).await?;

    let affected = sqlx::query("DELETE FROM contacts WHERE id = $1 AND account_id = $2")
        .bind(id)
        .bind(account_id)
        .execute(&state.db)
        .await?
        .rows_affected();

    if affected == 0 {
        return Err(AppError::NotFound("Contact not found".to_string()));
    }

    let _ = state.tx.send(WsEvent::new(
        "contact.deleted",
        json!({ "account_id": account_id, "id": id }),
    ));

    Ok(Json(json!({ "ok": true })))
}

#[derive(Debug, Deserialize)]
struct MergeContactsRequest {
    base_contact_id: i32,
    mergee_contact_id: i32,
}

async fn merge_contacts(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(account_id): Path<i32>,
    Json(payload): Json<MergeContactsRequest>,
) -> AppResult<Json<ContactView>> {
    ensure_account_member(&state.db, auth.user.id, account_id).await?;

    if payload.base_contact_id == payload.mergee_contact_id {
        return Err(AppError::UnprocessableEntity(
            "Cannot merge a contact with itself".to_string(),
        ));
    }

    let mut tx = state.db.begin().await?;

    let base = sqlx::query_as::<_, Contact>(
        "SELECT * FROM contacts WHERE id = $1 AND account_id = $2",
    )
    .bind(payload.base_contact_id)
    .bind(account_id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| AppError::NotFound("Base contact not found".to_string()))?;

    let mergee = sqlx::query_as::<_, Contact>(
        "SELECT * FROM contacts WHERE id = $1 AND account_id = $2",
    )
    .bind(payload.mergee_contact_id)
    .bind(account_id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| AppError::NotFound("Mergee contact not found".to_string()))?;

    sqlx::query(
        "UPDATE conversations SET contact_id = $1, updated_at = NOW() WHERE contact_id = $2 AND account_id = $3",
    )
    .bind(base.id)
    .bind(mergee.id)
    .bind(account_id)
    .execute(&mut *tx)
    .await?;

    sqlx::query("UPDATE contact_inboxes SET contact_id = $1 WHERE contact_id = $2")
        .bind(base.id)
        .bind(mergee.id)
        .execute(&mut *tx)
        .await?;

    sqlx::query("UPDATE notes SET contact_id = $1 WHERE contact_id = $2 AND account_id = $3")
        .bind(base.id)
        .bind(mergee.id)
        .bind(account_id)
        .execute(&mut *tx)
        .await?;

    let merged_name = if base.name.trim().is_empty() {
        mergee.name.clone()
    } else {
        base.name.clone()
    };
    let merged_email = base.email.clone().or(mergee.email.clone());
    let merged_phone = base.phone_number.clone().or(mergee.phone_number.clone());
    let merged_identifier = base.identifier.clone().or(mergee.identifier.clone());

    let mut merged_custom = mergee
        .custom_attributes
        .as_object()
        .cloned()
        .unwrap_or_default();
    if let Some(base_map) = base.custom_attributes.as_object() {
        for (k, v) in base_map {
            merged_custom.insert(k.clone(), v.clone());
        }
    }

    sqlx::query("DELETE FROM contacts WHERE id = $1 AND account_id = $2")
        .bind(mergee.id)
        .bind(account_id)
        .execute(&mut *tx)
        .await?;

    let updated_base = sqlx::query_as::<_, Contact>(
        r#"
        UPDATE contacts
        SET name = $1, email = $2, phone_number = $3, identifier = $4, custom_attributes = $5, updated_at = NOW()
        WHERE id = $6 AND account_id = $7
        RETURNING *
        "#,
    )
    .bind(merged_name)
    .bind(merged_email)
    .bind(merged_phone)
    .bind(merged_identifier)
    .bind(Value::Object(merged_custom))
    .bind(base.id)
    .bind(account_id)
    .fetch_one(&mut *tx)
    .await?;

    tx.commit().await?;

    let view = build_contact_view(&state.db, updated_base).await?;
    let _ = state.tx.send(WsEvent::new(
        "contact.merged",
        json!({ "account_id": account_id, "base_contact": &view, "mergee_contact_id": mergee.id }),
    ));
    let _ = state.tx.send(WsEvent::new(
        "contact.deleted",
        json!({ "account_id": account_id, "id": mergee.id }),
    ));

    Ok(Json(view))
}

async fn ensure_contact_in_account(
    db: &PgPool,
    account_id: i32,
    contact_id: i32,
) -> AppResult<()> {
    let exists: Option<i32> =
        sqlx::query_scalar("SELECT id FROM contacts WHERE id = $1 AND account_id = $2")
            .bind(contact_id)
            .bind(account_id)
            .fetch_optional(db)
            .await?;
    if exists.is_none() {
        return Err(AppError::NotFound("Contact not found".to_string()));
    }
    Ok(())
}

async fn list_notes(
    State(state): State<AppState>,
    auth: AuthUser,
    Path((account_id, contact_id)): Path<(i32, i32)>,
) -> AppResult<Json<Vec<Note>>> {
    ensure_account_member(&state.db, auth.user.id, account_id).await?;
    ensure_contact_in_account(&state.db, account_id, contact_id).await?;

    let notes = sqlx::query_as::<_, Note>(
        "SELECT * FROM notes WHERE account_id = $1 AND contact_id = $2 ORDER BY created_at DESC, id DESC",
    )
    .bind(account_id)
    .bind(contact_id)
    .fetch_all(&state.db)
    .await?;

    Ok(Json(notes))
}

#[derive(Debug, Deserialize)]
struct CreateNoteRequest {
    content: String,
}

async fn create_note(
    State(state): State<AppState>,
    auth: AuthUser,
    Path((account_id, contact_id)): Path<(i32, i32)>,
    Json(payload): Json<CreateNoteRequest>,
) -> AppResult<Json<Note>> {
    ensure_account_member(&state.db, auth.user.id, account_id).await?;
    ensure_contact_in_account(&state.db, account_id, contact_id).await?;

    let content = payload.content.trim();
    if content.is_empty() {
        return Err(AppError::UnprocessableEntity(
            "Note content cannot be empty".to_string(),
        ));
    }

    let note = sqlx::query_as::<_, Note>(
        r#"
        INSERT INTO notes (content, account_id, contact_id, user_id)
        VALUES ($1, $2, $3, $4)
        RETURNING *
        "#,
    )
    .bind(content)
    .bind(account_id)
    .bind(contact_id)
    .bind(auth.user.id)
    .fetch_one(&state.db)
    .await?;

    Ok(Json(note))
}

async fn delete_note(
    State(state): State<AppState>,
    auth: AuthUser,
    Path((account_id, contact_id, id)): Path<(i32, i32, i32)>,
) -> AppResult<Json<Value>> {
    ensure_account_member(&state.db, auth.user.id, account_id).await?;

    let affected = sqlx::query(
        "DELETE FROM notes WHERE id = $1 AND contact_id = $2 AND account_id = $3",
    )
    .bind(id)
    .bind(contact_id)
    .bind(account_id)
    .execute(&state.db)
    .await?
    .rows_affected();

    if affected == 0 {
        return Err(AppError::NotFound("Note not found".to_string()));
    }

    Ok(Json(json!({ "ok": true })))
}

async fn get_contact_labels(
    State(state): State<AppState>,
    auth: AuthUser,
    Path((account_id, contact_id)): Path<(i32, i32)>,
) -> AppResult<Json<Value>> {
    ensure_account_member(&state.db, auth.user.id, account_id).await?;
    ensure_contact_in_account(&state.db, account_id, contact_id).await?;

    let labels = get_entity_labels(&state.db, "Contact", contact_id as i64).await?;
    Ok(Json(json!({ "payload": labels })))
}

#[derive(Debug, Deserialize)]
struct LabelsPayload {
    labels: Vec<String>,
}

async fn update_contact_labels(
    State(state): State<AppState>,
    auth: AuthUser,
    Path((account_id, contact_id)): Path<(i32, i32)>,
    Json(payload): Json<LabelsPayload>,
) -> AppResult<Json<Value>> {
    ensure_account_member(&state.db, auth.user.id, account_id).await?;
    ensure_contact_in_account(&state.db, account_id, contact_id).await?;

    let labels =
        sync_entity_labels(&state.db, "Contact", contact_id as i64, &payload.labels).await?;
    Ok(Json(json!({ "payload": labels })))
}

#[derive(Debug, Deserialize)]
struct CreateContactInboxRequest {
    inbox_id: i32,
    source_id: Option<String>,
}

async fn create_contact_inbox(
    State(state): State<AppState>,
    auth: AuthUser,
    Path((account_id, contact_id)): Path<(i32, i32)>,
    Json(payload): Json<CreateContactInboxRequest>,
) -> AppResult<Json<ContactInboxView>> {
    ensure_account_member(&state.db, auth.user.id, account_id).await?;
    ensure_contact_in_account(&state.db, account_id, contact_id).await?;

    let inbox_exists: Option<i32> =
        sqlx::query_scalar("SELECT id FROM inboxes WHERE id = $1 AND account_id = $2")
            .bind(payload.inbox_id)
            .bind(account_id)
            .fetch_optional(&state.db)
            .await?;
    if inbox_exists.is_none() {
        return Err(AppError::NotFound("Inbox not found".to_string()));
    }

    let source_id = payload
        .source_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());

    let ci = sqlx::query_as::<_, ContactInbox>(
        r#"
        INSERT INTO contact_inboxes (contact_id, inbox_id, source_id)
        VALUES ($1, $2, $3)
        ON CONFLICT (inbox_id, source_id) DO UPDATE SET contact_id = EXCLUDED.contact_id
        RETURNING *
        "#,
    )
    .bind(contact_id)
    .bind(payload.inbox_id)
    .bind(source_id)
    .fetch_one(&state.db)
    .await?;

    Ok(Json(ContactInboxView {
        source_id: ci.source_id,
        pubsub_token: ci.pubsub_token,
        hmac_verified: ci.hmac_verified,
        inbox_id: ci.inbox_id,
    }))
}
