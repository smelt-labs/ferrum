use crate::api::auth::{ensure_account_admin, AuthUser};
use crate::state::AppState;
use axum::{
    extract::{Path, Query, State},
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    routing::get,
    Json, Router,
};
use chrono::{DateTime, Duration, TimeZone, Utc};
use ferrum_core::{
    error::{AppError, AppResult},
    models::report::{DimensionReportItem, ReportSummary, TimeseriesPoint},
};
use serde::Deserialize;
use serde_json::{json, Value};

pub fn router() -> Router<AppState> {
    Router::new()
        .route(
            "/api/v2/accounts/{account_id}/reports",
            get(get_timeseries),
        )
        .route(
            "/api/v2/accounts/{account_id}/reports/summary",
            get(get_summary),
        )
        .route(
            "/api/v2/accounts/{account_id}/reports/agents",
            get(get_agents_report),
        )
        .route(
            "/api/v2/accounts/{account_id}/reports/inboxes",
            get(get_inboxes_report),
        )
        .route(
            "/api/v2/accounts/{account_id}/reports/labels",
            get(get_labels_report),
        )
        .route(
            "/api/v2/accounts/{account_id}/reports/teams",
            get(get_teams_report),
        )
        .route(
            "/api/v2/accounts/{account_id}/reports/conversations",
            get(get_conversations_csv),
        )
        .route(
            "/api/v2/accounts/{account_id}/reports/drilldown",
            get(get_drilldown),
        )
}

#[derive(Debug, Deserialize)]
struct ReportQuery {
    metric: Option<String>,
    #[serde(rename = "type")]
    report_type: Option<String>,
    id: Option<i32>,
    since: Option<i64>,
    until: Option<i64>,
    group_by: Option<String>,
    business_hours: Option<bool>,
    format: Option<String>,
}

fn parse_range(since: Option<i64>, until: Option<i64>) -> AppResult<(DateTime<Utc>, DateTime<Utc>)> {
    let now = Utc::now();
    let until_dt = match until {
        Some(ts) => Utc
            .timestamp_opt(ts, 0)
            .single()
            .ok_or_else(|| AppError::UnprocessableEntity("Invalid until timestamp".to_string()))?,
        None => now,
    };
    let since_dt = match since {
        Some(ts) => Utc
            .timestamp_opt(ts, 0)
            .single()
            .ok_or_else(|| AppError::UnprocessableEntity("Invalid since timestamp".to_string()))?,
        None => until_dt - Duration::days(7),
    };
    if since_dt > until_dt {
        return Err(AppError::UnprocessableEntity(
            "since must be <= until".to_string(),
        ));
    }
    Ok((since_dt, until_dt))
}

fn normalize_group_by(g: Option<&str>) -> (&'static str, &'static str) {
    match g.unwrap_or("day").trim().to_ascii_lowercase().as_str() {
        "hour" => ("hour", "1 hour"),
        "week" => ("week", "1 week"),
        "month" => ("month", "1 month"),
        "year" => ("year", "1 year"),
        _ => ("day", "1 day"),
    }
}

fn wants_csv(headers: &HeaderMap, format_param: Option<&str>) -> bool {
    if format_param
        .map(|f| f.eq_ignore_ascii_case("csv"))
        .unwrap_or(false)
    {
        return true;
    }
    headers
        .get(header::ACCEPT)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.contains("text/csv"))
        .unwrap_or(false)
}

fn csv_response(filename: &str, body: String) -> Response {
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/csv; charset=utf-8"),
    );
    if let Ok(disp) = HeaderValue::from_str(&format!("attachment; filename=\"{}\"", filename)) {
        headers.insert(header::CONTENT_DISPOSITION, disp);
    }
    (StatusCode::OK, headers, body).into_response()
}

fn csv_escape(s: &str) -> String {
    if s.contains(',') || s.contains('"') || s.contains('\n') || s.contains('\r') {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

fn dimension_filter_sql(report_type: Option<&str>, id: Option<i32>) -> (&'static str, &'static str) {
    match (report_type.unwrap_or("account"), id) {
        ("agent", Some(_)) => (" AND assignee_id = $4", " AND user_id = $4"),
        ("inbox", Some(_)) => (" AND inbox_id = $4", " AND inbox_id = $4"),
        ("team", Some(_)) => (" AND team_id = $4", " AND conversation_id IN (SELECT id FROM conversations WHERE team_id = $4)"),
        ("label", Some(_)) => (
            " AND id IN (SELECT taggable_id FROM taggings WHERE taggable_type = 'Conversation' AND context = 'labels' AND tag_id = $4)",
            " AND conversation_id IN (SELECT taggable_id FROM taggings WHERE taggable_type = 'Conversation' AND context = 'labels' AND tag_id = $4)",
        ),
        _ => ("", ""),
    }
}

async fn get_summary(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(account_id): Path<i32>,
    Query(query): Query<ReportQuery>,
) -> AppResult<Json<ReportSummary>> {
    ensure_account_admin(&state.db, auth.user.id, account_id).await?;
    let (since_dt, until_dt) = parse_range(query.since, query.until)?;
    let (conv_filter, event_filter) =
        dimension_filter_sql(query.report_type.as_deref(), query.id);
    let bh = query.business_hours.unwrap_or(false);
    let val_expr = if bh {
        "COALESCE(value_in_business_hours, value)"
    } else {
        "value"
    };

    let conv_sql = format!(
        "SELECT COUNT(*) FROM conversations WHERE account_id = $1 AND created_at >= $2 AND created_at <= $3{}",
        conv_filter
    );
    let mut q = sqlx::query_scalar::<_, i64>(&conv_sql)
        .bind(account_id)
        .bind(since_dt)
        .bind(until_dt);
    if !conv_filter.is_empty() {
        q = q.bind(query.id.unwrap_or(0));
    }
    let conversations_count = q.fetch_one(&state.db).await?;

    let msg_sql_base = |msg_type: i32| -> String {
        let extra = match (query.report_type.as_deref(), query.id) {
            (Some("inbox"), Some(_)) => " AND m.inbox_id = $4",
            (Some("agent"), Some(_)) => " AND c.assignee_id = $4",
            (Some("team"), Some(_)) => " AND c.team_id = $4",
            (Some("label"), Some(_)) => " AND c.id IN (SELECT taggable_id FROM taggings WHERE taggable_type = 'Conversation' AND context = 'labels' AND tag_id = $4)",
            _ => "",
        };
        format!(
            "SELECT COUNT(*) FROM messages m INNER JOIN conversations c ON c.id = m.conversation_id WHERE m.account_id = $1 AND m.message_type = {} AND m.private = FALSE AND m.created_at >= $2 AND m.created_at <= $3{}",
            msg_type, extra
        )
    };

    let in_sql = msg_sql_base(0);
    let mut q_in = sqlx::query_scalar::<_, i64>(&in_sql)
        .bind(account_id)
        .bind(since_dt)
        .bind(until_dt);
    if !conv_filter.is_empty() {
        q_in = q_in.bind(query.id.unwrap_or(0));
    }
    let incoming_messages_count = q_in.fetch_one(&state.db).await?;

    let out_sql = msg_sql_base(1);
    let mut q_out = sqlx::query_scalar::<_, i64>(&out_sql)
        .bind(account_id)
        .bind(since_dt)
        .bind(until_dt);
    if !conv_filter.is_empty() {
        q_out = q_out.bind(query.id.unwrap_or(0));
    }
    let outgoing_messages_count = q_out.fetch_one(&state.db).await?;

    let avg_event = |name: &str| {
        format!(
            "SELECT COALESCE(AVG({}), 0.0)::double precision FROM reporting_events WHERE account_id = $1 AND name = '{}' AND created_at >= $2 AND created_at <= $3{}",
            val_expr, name, event_filter
        )
    };

    let frt_sql = avg_event("first_response");
    let mut q_frt = sqlx::query_scalar::<_, f64>(&frt_sql)
        .bind(account_id)
        .bind(since_dt)
        .bind(until_dt);
    if !event_filter.is_empty() {
        q_frt = q_frt.bind(query.id.unwrap_or(0));
    }
    let avg_first_response_time = q_frt.fetch_one(&state.db).await?;

    let res_avg_sql = avg_event("conversation_resolved");
    let mut q_res_avg = sqlx::query_scalar::<_, f64>(&res_avg_sql)
        .bind(account_id)
        .bind(since_dt)
        .bind(until_dt);
    if !event_filter.is_empty() {
        q_res_avg = q_res_avg.bind(query.id.unwrap_or(0));
    }
    let avg_resolution_time = q_res_avg.fetch_one(&state.db).await?;

    let res_cnt_sql = format!(
        "SELECT COUNT(*) FROM reporting_events WHERE account_id = $1 AND name = 'conversation_resolved' AND created_at >= $2 AND created_at <= $3{}",
        event_filter
    );
    let mut q_res_cnt = sqlx::query_scalar::<_, i64>(&res_cnt_sql)
        .bind(account_id)
        .bind(since_dt)
        .bind(until_dt);
    if !event_filter.is_empty() {
        q_res_cnt = q_res_cnt.bind(query.id.unwrap_or(0));
    }
    let resolutions_count = q_res_cnt.fetch_one(&state.db).await?;

    let reply_sql = avg_event("reply_time");
    let mut q_reply = sqlx::query_scalar::<_, f64>(&reply_sql)
        .bind(account_id)
        .bind(since_dt)
        .bind(until_dt);
    if !event_filter.is_empty() {
        q_reply = q_reply.bind(query.id.unwrap_or(0));
    }
    let reply_time = q_reply.fetch_one(&state.db).await?;

    Ok(Json(ReportSummary {
        conversations_count,
        incoming_messages_count,
        outgoing_messages_count,
        avg_first_response_time,
        avg_resolution_time,
        resolutions_count,
        reply_time,
        previous: None,
    }))
}

async fn get_timeseries(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(account_id): Path<i32>,
    Query(query): Query<ReportQuery>,
) -> AppResult<Json<Vec<TimeseriesPoint>>> {
    ensure_account_admin(&state.db, auth.user.id, account_id).await?;
    let (since_dt, until_dt) = parse_range(query.since, query.until)?;
    let metric = query
        .metric
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AppError::UnprocessableEntity("metric is required".to_string()))?;

    let valid_metrics = [
        "conversations_count",
        "incoming_messages_count",
        "outgoing_messages_count",
        "avg_first_response_time",
        "avg_resolution_time",
        "resolutions_count",
        "reply_time",
        "bot_resolutions_count",
        "bot_handoffs_count",
    ];
    if !valid_metrics.contains(&metric) {
        return Err(AppError::UnprocessableEntity(format!(
            "Invalid metric: {}",
            metric
        )));
    }

    let (trunc_unit, interval_str) = normalize_group_by(query.group_by.as_deref());
    let (conv_filter, event_filter) =
        dimension_filter_sql(query.report_type.as_deref(), query.id);
    let val_expr = if query.business_hours.unwrap_or(false) {
        "COALESCE(value_in_business_hours, value)"
    } else {
        "value"
    };

    #[derive(sqlx::FromRow)]
    struct BucketRow {
        ts: i64,
        val: f64,
    }

    let sql = match metric {
        "conversations_count" => format!(
            r#"
            WITH buckets AS (
                SELECT generate_series(
                    DATE_TRUNC('{u}', $2::timestamptz),
                    DATE_TRUNC('{u}', $3::timestamptz),
                    '{iv}'::interval
                ) AS bucket
            )
            SELECT EXTRACT(EPOCH FROM b.bucket)::bigint AS ts,
                   COALESCE(COUNT(c.id), 0)::double precision AS val
            FROM buckets b
            LEFT JOIN conversations c
              ON DATE_TRUNC('{u}', c.created_at) = b.bucket
             AND c.account_id = $1
             AND c.created_at >= $2 AND c.created_at <= $3
             {cf}
            GROUP BY b.bucket
            ORDER BY b.bucket ASC
            "#,
            u = trunc_unit,
            iv = interval_str,
            cf = conv_filter.replace("assignee_id", "c.assignee_id").replace("inbox_id", "c.inbox_id").replace("team_id", "c.team_id"),
        ),
        "incoming_messages_count" | "outgoing_messages_count" => {
            let mtype = if metric == "incoming_messages_count" { 0 } else { 1 };
            format!(
                r#"
                WITH buckets AS (
                    SELECT generate_series(
                        DATE_TRUNC('{u}', $2::timestamptz),
                        DATE_TRUNC('{u}', $3::timestamptz),
                        '{iv}'::interval
                    ) AS bucket
                )
                SELECT EXTRACT(EPOCH FROM b.bucket)::bigint AS ts,
                       COALESCE(COUNT(m.id), 0)::double precision AS val
                FROM buckets b
                LEFT JOIN messages m
                  ON DATE_TRUNC('{u}', m.created_at) = b.bucket
                 AND m.account_id = $1
                 AND m.message_type = {mt}
                 AND m.private = FALSE
                 AND m.created_at >= $2 AND m.created_at <= $3
                GROUP BY b.bucket
                ORDER BY b.bucket ASC
                "#,
                u = trunc_unit,
                iv = interval_str,
                mt = mtype,
            )
        }
        "resolutions_count" | "bot_resolutions_count" | "bot_handoffs_count" => {
            let ev_name = match metric {
                "bot_resolutions_count" => "bot_resolutions_count",
                "bot_handoffs_count" => "bot_handoffs_count",
                _ => "conversation_resolved",
            };
            format!(
                r#"
                WITH buckets AS (
                    SELECT generate_series(
                        DATE_TRUNC('{u}', $2::timestamptz),
                        DATE_TRUNC('{u}', $3::timestamptz),
                        '{iv}'::interval
                    ) AS bucket
                )
                SELECT EXTRACT(EPOCH FROM b.bucket)::bigint AS ts,
                       COALESCE(COUNT(r.id), 0)::double precision AS val
                FROM buckets b
                LEFT JOIN reporting_events r
                  ON DATE_TRUNC('{u}', r.created_at) = b.bucket
                 AND r.account_id = $1
                 AND r.name = '{ev}'
                 AND r.created_at >= $2 AND r.created_at <= $3
                 {ef}
                GROUP BY b.bucket
                ORDER BY b.bucket ASC
                "#,
                u = trunc_unit,
                iv = interval_str,
                ev = ev_name,
                ef = event_filter,
            )
        }
        _ => {
            let ev_name = match metric {
                "avg_first_response_time" => "first_response",
                "avg_resolution_time" => "conversation_resolved",
                _ => "reply_time",
            };
            format!(
                r#"
                WITH buckets AS (
                    SELECT generate_series(
                        DATE_TRUNC('{u}', $2::timestamptz),
                        DATE_TRUNC('{u}', $3::timestamptz),
                        '{iv}'::interval
                    ) AS bucket
                )
                SELECT EXTRACT(EPOCH FROM b.bucket)::bigint AS ts,
                       COALESCE(AVG(r.{ve}), 0.0)::double precision AS val
                FROM buckets b
                LEFT JOIN reporting_events r
                  ON DATE_TRUNC('{u}', r.created_at) = b.bucket
                 AND r.account_id = $1
                 AND r.name = '{ev}'
                 AND r.created_at >= $2 AND r.created_at <= $3
                 {ef}
                GROUP BY b.bucket
                ORDER BY b.bucket ASC
                "#,
                u = trunc_unit,
                iv = interval_str,
                ve = val_expr,
                ev = ev_name,
                ef = event_filter,
            )
        }
    };

    let mut q = sqlx::query_as::<_, BucketRow>(&sql)
        .bind(account_id)
        .bind(since_dt)
        .bind(until_dt);
    if sql.contains("$4") {
        q = q.bind(query.id.unwrap_or(0));
    }
    let rows = q.fetch_all(&state.db).await?;
    Ok(Json(
        rows.into_iter()
            .map(|r| TimeseriesPoint {
                value: r.val,
                timestamp: r.ts,
            })
            .collect(),
    ))
}

#[derive(sqlx::FromRow)]
struct DimRow {
    id: i32,
    name: String,
    conversations_count: i64,
    avg_first_response_time: f64,
    avg_resolution_time: f64,
    resolutions_count: i64,
}

fn dimension_items_response(
    headers: &HeaderMap,
    format_param: Option<&str>,
    filename: &str,
    items: Vec<DimensionReportItem>,
) -> Response {
    if wants_csv(headers, format_param) {
        let mut csv = String::from("id,name,conversations_count,avg_first_response_time,avg_resolution_time,resolutions_count\n");
        for item in &items {
            csv.push_str(&format!(
                "{},{},{},{:.2},{:.2},{}\n",
                item.id,
                csv_escape(&item.name),
                item.conversations_count,
                item.avg_first_response_time,
                item.avg_resolution_time,
                item.resolutions_count
            ));
        }
        csv_response(filename, csv)
    } else {
        Json(items).into_response()
    }
}

async fn get_agents_report(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(account_id): Path<i32>,
    headers: HeaderMap,
    Query(query): Query<ReportQuery>,
) -> AppResult<Response> {
    ensure_account_admin(&state.db, auth.user.id, account_id).await?;
    let (since_dt, until_dt) = parse_range(query.since, query.until)?;

    let rows = sqlx::query_as::<_, DimRow>(
        r#"
        SELECT u.id,
               u.name,
               COALESCE((SELECT COUNT(*) FROM conversations c WHERE c.account_id = $1 AND c.assignee_id = u.id AND c.created_at >= $2 AND c.created_at <= $3), 0) AS conversations_count,
               COALESCE((SELECT AVG(r.value) FROM reporting_events r WHERE r.account_id = $1 AND r.user_id = u.id AND r.name = 'first_response' AND r.created_at >= $2 AND r.created_at <= $3), 0.0)::double precision AS avg_first_response_time,
               COALESCE((SELECT AVG(r.value) FROM reporting_events r WHERE r.account_id = $1 AND r.user_id = u.id AND r.name = 'conversation_resolved' AND r.created_at >= $2 AND r.created_at <= $3), 0.0)::double precision AS avg_resolution_time,
               COALESCE((SELECT COUNT(*) FROM reporting_events r WHERE r.account_id = $1 AND r.user_id = u.id AND r.name = 'conversation_resolved' AND r.created_at >= $2 AND r.created_at <= $3), 0) AS resolutions_count
        FROM account_users au
        INNER JOIN users u ON u.id = au.user_id
        WHERE au.account_id = $1
        ORDER BY u.id ASC
        "#,
    )
    .bind(account_id)
    .bind(since_dt)
    .bind(until_dt)
    .fetch_all(&state.db)
    .await?;

    let items: Vec<DimensionReportItem> = rows
        .into_iter()
        .map(|r| DimensionReportItem {
            id: r.id,
            name: r.name,
            conversations_count: r.conversations_count,
            avg_first_response_time: r.avg_first_response_time,
            avg_resolution_time: r.avg_resolution_time,
            resolutions_count: r.resolutions_count,
        })
        .collect();

    Ok(dimension_items_response(
        &headers,
        query.format.as_deref(),
        "agents-report.csv",
        items,
    ))
}

async fn get_inboxes_report(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(account_id): Path<i32>,
    headers: HeaderMap,
    Query(query): Query<ReportQuery>,
) -> AppResult<Response> {
    ensure_account_admin(&state.db, auth.user.id, account_id).await?;
    let (since_dt, until_dt) = parse_range(query.since, query.until)?;

    let rows = sqlx::query_as::<_, DimRow>(
        r#"
        SELECT i.id,
               i.name,
               COALESCE((SELECT COUNT(*) FROM conversations c WHERE c.account_id = $1 AND c.inbox_id = i.id AND c.created_at >= $2 AND c.created_at <= $3), 0) AS conversations_count,
               COALESCE((SELECT AVG(r.value) FROM reporting_events r WHERE r.account_id = $1 AND r.inbox_id = i.id AND r.name = 'first_response' AND r.created_at >= $2 AND r.created_at <= $3), 0.0)::double precision AS avg_first_response_time,
               COALESCE((SELECT AVG(r.value) FROM reporting_events r WHERE r.account_id = $1 AND r.inbox_id = i.id AND r.name = 'conversation_resolved' AND r.created_at >= $2 AND r.created_at <= $3), 0.0)::double precision AS avg_resolution_time,
               COALESCE((SELECT COUNT(*) FROM reporting_events r WHERE r.account_id = $1 AND r.inbox_id = i.id AND r.name = 'conversation_resolved' AND r.created_at >= $2 AND r.created_at <= $3), 0) AS resolutions_count
        FROM inboxes i
        WHERE i.account_id = $1
        ORDER BY i.id ASC
        "#,
    )
    .bind(account_id)
    .bind(since_dt)
    .bind(until_dt)
    .fetch_all(&state.db)
    .await?;

    let items: Vec<DimensionReportItem> = rows
        .into_iter()
        .map(|r| DimensionReportItem {
            id: r.id,
            name: r.name,
            conversations_count: r.conversations_count,
            avg_first_response_time: r.avg_first_response_time,
            avg_resolution_time: r.avg_resolution_time,
            resolutions_count: r.resolutions_count,
        })
        .collect();

    Ok(dimension_items_response(
        &headers,
        query.format.as_deref(),
        "inboxes-report.csv",
        items,
    ))
}

async fn get_teams_report(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(account_id): Path<i32>,
    headers: HeaderMap,
    Query(query): Query<ReportQuery>,
) -> AppResult<Response> {
    ensure_account_admin(&state.db, auth.user.id, account_id).await?;
    let (since_dt, until_dt) = parse_range(query.since, query.until)?;

    let rows = sqlx::query_as::<_, DimRow>(
        r#"
        SELECT t.id,
               t.name,
               COALESCE((SELECT COUNT(*) FROM conversations c WHERE c.account_id = $1 AND c.team_id = t.id AND c.created_at >= $2 AND c.created_at <= $3), 0) AS conversations_count,
               COALESCE((SELECT AVG(r.value) FROM reporting_events r INNER JOIN conversations c ON c.id = r.conversation_id WHERE r.account_id = $1 AND c.team_id = t.id AND r.name = 'first_response' AND r.created_at >= $2 AND r.created_at <= $3), 0.0)::double precision AS avg_first_response_time,
               COALESCE((SELECT AVG(r.value) FROM reporting_events r INNER JOIN conversations c ON c.id = r.conversation_id WHERE r.account_id = $1 AND c.team_id = t.id AND r.name = 'conversation_resolved' AND r.created_at >= $2 AND r.created_at <= $3), 0.0)::double precision AS avg_resolution_time,
               COALESCE((SELECT COUNT(*) FROM reporting_events r INNER JOIN conversations c ON c.id = r.conversation_id WHERE r.account_id = $1 AND c.team_id = t.id AND r.name = 'conversation_resolved' AND r.created_at >= $2 AND r.created_at <= $3), 0) AS resolutions_count
        FROM teams t
        WHERE t.account_id = $1
        ORDER BY t.id ASC
        "#,
    )
    .bind(account_id)
    .bind(since_dt)
    .bind(until_dt)
    .fetch_all(&state.db)
    .await?;

    let items: Vec<DimensionReportItem> = rows
        .into_iter()
        .map(|r| DimensionReportItem {
            id: r.id,
            name: r.name,
            conversations_count: r.conversations_count,
            avg_first_response_time: r.avg_first_response_time,
            avg_resolution_time: r.avg_resolution_time,
            resolutions_count: r.resolutions_count,
        })
        .collect();

    Ok(dimension_items_response(
        &headers,
        query.format.as_deref(),
        "teams-report.csv",
        items,
    ))
}

async fn get_labels_report(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(account_id): Path<i32>,
    headers: HeaderMap,
    Query(query): Query<ReportQuery>,
) -> AppResult<Response> {
    ensure_account_admin(&state.db, auth.user.id, account_id).await?;
    let (since_dt, until_dt) = parse_range(query.since, query.until)?;

    let rows = sqlx::query_as::<_, DimRow>(
        r#"
        SELECT l.id,
               l.title AS name,
               COALESCE((
                   SELECT COUNT(DISTINCT c.id) FROM conversations c
                   INNER JOIN taggings tg ON tg.taggable_type = 'Conversation' AND tg.taggable_id = c.id AND tg.context = 'labels'
                   INNER JOIN tags t ON t.id = tg.tag_id AND t.name = l.title
                   WHERE c.account_id = $1 AND c.created_at >= $2 AND c.created_at <= $3
               ), 0) AS conversations_count,
               0.0::double precision AS avg_first_response_time,
               0.0::double precision AS avg_resolution_time,
               COALESCE((
                   SELECT COUNT(DISTINCT r.id) FROM reporting_events r
                   INNER JOIN taggings tg ON tg.taggable_type = 'Conversation' AND tg.taggable_id = r.conversation_id AND tg.context = 'labels'
                   INNER JOIN tags t ON t.id = tg.tag_id AND t.name = l.title
                   WHERE r.account_id = $1 AND r.name = 'conversation_resolved' AND r.created_at >= $2 AND r.created_at <= $3
               ), 0) AS resolutions_count
        FROM labels l
        WHERE l.account_id = $1
        ORDER BY l.id ASC
        "#,
    )
    .bind(account_id)
    .bind(since_dt)
    .bind(until_dt)
    .fetch_all(&state.db)
    .await?;

    let items: Vec<DimensionReportItem> = rows
        .into_iter()
        .map(|r| DimensionReportItem {
            id: r.id,
            name: r.name,
            conversations_count: r.conversations_count,
            avg_first_response_time: r.avg_first_response_time,
            avg_resolution_time: r.avg_resolution_time,
            resolutions_count: r.resolutions_count,
        })
        .collect();

    Ok(dimension_items_response(
        &headers,
        query.format.as_deref(),
        "labels-report.csv",
        items,
    ))
}

async fn get_conversations_csv(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(account_id): Path<i32>,
    Query(query): Query<ReportQuery>,
) -> AppResult<Response> {
    ensure_account_admin(&state.db, auth.user.id, account_id).await?;
    let (since_dt, until_dt) = parse_range(query.since, query.until)?;

    #[derive(sqlx::FromRow)]
    struct CsvConvRow {
        display_id: i32,
        status: i32,
        inbox_name: Option<String>,
        assignee_name: Option<String>,
        contact_name: Option<String>,
        created_at: DateTime<Utc>,
    }

    let rows = sqlx::query_as::<_, CsvConvRow>(
        r#"
        SELECT c.display_id,
               c.status,
               i.name AS inbox_name,
               u.name AS assignee_name,
               ct.name AS contact_name,
               c.created_at
        FROM conversations c
        LEFT JOIN inboxes i ON i.id = c.inbox_id
        LEFT JOIN users u ON u.id = c.assignee_id
        LEFT JOIN contacts ct ON ct.id = c.contact_id
        WHERE c.account_id = $1 AND c.created_at >= $2 AND c.created_at <= $3
        ORDER BY c.display_id ASC
        "#,
    )
    .bind(account_id)
    .bind(since_dt)
    .bind(until_dt)
    .fetch_all(&state.db)
    .await?;

    let mut csv = String::from("display_id,status,inbox,assignee,contact,created_at\n");
    for r in rows {
        let status_str = match r.status {
            1 => "resolved",
            2 => "pending",
            3 => "snoozed",
            _ => "open",
        };
        csv.push_str(&format!(
            "{},{},{},{},{},{}\n",
            r.display_id,
            status_str,
            csv_escape(r.inbox_name.as_deref().unwrap_or("")),
            csv_escape(r.assignee_name.as_deref().unwrap_or("")),
            csv_escape(r.contact_name.as_deref().unwrap_or("")),
            r.created_at.to_rfc3339()
        ));
    }

    Ok(csv_response("conversations-report.csv", csv))
}

async fn get_drilldown(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(account_id): Path<i32>,
    Query(query): Query<ReportQuery>,
) -> AppResult<Json<Value>> {
    ensure_account_admin(&state.db, auth.user.id, account_id).await?;
    let (since_dt, until_dt) = parse_range(query.since, query.until)?;

    #[derive(sqlx::FromRow, serde::Serialize)]
    struct DrilldownRow {
        id: i64,
        name: String,
        value: f64,
        conversation_id: Option<i32>,
        user_id: Option<i32>,
        inbox_id: Option<i32>,
        created_at: DateTime<Utc>,
    }

    let rows = sqlx::query_as::<_, DrilldownRow>(
        r#"
        SELECT id, name, value, conversation_id, user_id, inbox_id, created_at
        FROM reporting_events
        WHERE account_id = $1 AND created_at >= $2 AND created_at <= $3
        ORDER BY created_at DESC
        LIMIT 200
        "#,
    )
    .bind(account_id)
    .bind(since_dt)
    .bind(until_dt)
    .fetch_all(&state.db)
    .await?;

    Ok(Json(json!({ "payload": rows })))
}
