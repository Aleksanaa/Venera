use crate::store::{
    ExportCursor, ExportRange, Result, export_message, visible_event_predicate,
};
use axum::{
    Json, Router,
    body::{Body, Bytes},
    extract::{
        ConnectInfo, Path, Query, Request, State, connect_info::Connected,
        rejection::QueryRejection,
    },
    http::{StatusCode, header, uri::Authority},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
    serve::IncomingStream,
};
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    path::PathBuf,
    time::Duration,
};
use tokio::net::TcpListener;
use tokio_stream::wrappers::ReceiverStream;
use tower_http::services::{ServeDir, ServeFile};
use venera_debug_protocol::{Filter, LogRecord, Target, matches_filter, v1::DecimalU64};

#[derive(Debug)]
struct ApiError(StatusCode, String);
impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.0, Json(json!({"error": self.1}))).into_response()
    }
}
fn internal(error: impl std::fmt::Display) -> ApiError {
    ApiError(StatusCode::INTERNAL_SERVER_ERROR, error.to_string())
}
fn bad(error: impl std::fmt::Display) -> ApiError {
    ApiError(StatusCode::BAD_REQUEST, error.to_string())
}

#[derive(Default, Deserialize)]
struct Filters {
    component: Option<String>,
    level: Option<String>,
    program: Option<String>,
    pid: Option<String>,
    start_time_filetime: Option<String>,
    boot_time_filetime: Option<String>,
    start_key: Option<String>,
    include_descendants: Option<String>,
    q: Option<String>,
    from: Option<String>,
    until: Option<String>,
}
impl Filters {
    fn range(&self) -> std::result::Result<ExportRange, ApiError> {
        ExportRange::parse(self.from.as_deref(), self.until.as_deref()).map_err(bad)
    }
    fn instance(&self) -> std::result::Result<Option<Filter>, ApiError> {
        match (&self.pid, &self.start_time_filetime) {
            (Some(pid), Some(start)) => {
                let canonical = |value: &str| {
                    value
                        .parse::<DecimalU64>()
                        .map(|n| n.to_string())
                        .map_err(bad)
                };
                let include_descendants = self
                    .include_descendants
                    .as_deref()
                    .map(str::parse::<bool>)
                    .transpose()
                    .map_err(bad)?
                    .unwrap_or(false);
                if self.start_key.is_some() && self.boot_time_filetime.is_none() {
                    return Err(bad("Process start key requires boot_time_filetime"));
                }
                Ok(Some(Filter {
                    targets: vec![Target::ProcessInstance {
                        pid: pid.parse().map_err(bad)?,
                        start_time_filetime: canonical(start)?,
                        boot_time_filetime: self
                            .boot_time_filetime
                            .as_deref()
                            .map(canonical)
                            .transpose()?,
                        start_key: self.start_key.as_deref().map(canonical).transpose()?,
                        include_descendants,
                    }],
                    ..Filter::default()
                }))
            }
            (None, None)
                if self.boot_time_filetime.is_none()
                    && self.start_key.is_none()
                    && self.include_descendants.is_none() =>
            {
                Ok(None)
            }
            _ => Err(bad(
                "Process instance filters require pid and start_time_filetime",
            )),
        }
    }
    fn matches(&self, message: &Value, instance: Option<&Filter>) -> bool {
        let text = |key: &str| message.get(key).and_then(Value::as_str).unwrap_or("");
        let contains = |haystack: &str, needle: &str| {
            haystack
                .to_ascii_lowercase()
                .contains(&needle.to_ascii_lowercase())
        };
        self.component
            .as_ref()
            .is_none_or(|v| text("component").eq_ignore_ascii_case(v))
            && self
                .level
                .as_ref()
                .is_none_or(|v| text("level").eq_ignore_ascii_case(v))
            && self.program.as_ref().is_none_or(|v| {
                contains(message["process"]["exe_path"].as_str().unwrap_or(""), v)
                    || message["process"]["pid"]
                        .as_u64()
                        .is_some_and(|pid| pid.to_string() == *v)
            })
            && self.q.as_ref().is_none_or(|v| contains(text("text"), v))
            && instance.is_none_or(|filter| {
                message["type"] == "log"
                    && LogRecord::deserialize(message)
                        .is_ok_and(|record| matches_filter(filter, &record, &record.ancestors))
            })
    }
}
#[derive(Deserialize)]
struct EventsQuery {
    limit: Option<usize>,
    before: Option<String>,
    after: Option<String>,
    gap_window: Option<String>,
    #[serde(flatten)]
    filters: Filters,
}
fn id(value: &str) -> std::result::Result<i64, ApiError> {
    if value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
        return Err(bad("Event ID must be a decimal integer"));
    }
    value.parse().map_err(bad)
}
fn open(path: &std::path::Path) -> Result<Connection> {
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    db.busy_timeout(Duration::from_secs(2))?;
    Ok(db)
}

// Only synthetic journal rows can have a gap record.
const GAP_MARKER: &str = "CASE WHEN e.journal_id IS NOT NULL AND e.position IS NULL THEN EXISTS(SELECT 1 FROM history_missing g WHERE g.id=e.id) ELSE 0 END";

fn event(id: i64, received: String, message: String, raw: Option<String>) -> Result<Value> {
    let value: Value = serde_json::from_str(&message)?;
    let raw_message = raw.unwrap_or_else(|| message.clone());
    Ok(
        json!({"id":id.to_string(), "received_at":received, "message":value, "raw_message":raw_message}),
    )
}

async fn events(
    State(path): State<PathBuf>,
    query: std::result::Result<Query<EventsQuery>, QueryRejection>,
) -> std::result::Result<Json<Value>, ApiError> {
    let Query(query) = query.map_err(bad)?;
    event_page(path, query, None).await
}

#[derive(Deserialize)]
struct FollowBody {
    gap_ids: Vec<String>,
}

async fn follow(
    State(path): State<PathBuf>,
    query: std::result::Result<Query<EventsQuery>, QueryRejection>,
    Json(body): Json<FollowBody>,
) -> std::result::Result<Json<Value>, ApiError> {
    let Query(query) = query.map_err(bad)?;
    if query.after.is_none() || query.gap_window.is_some() {
        return Err(bad("Follow requires an after cursor and uses gap_ids for reconciliation"));
    }
    if body.gap_ids.len() > 5001 {
        return Err(bad("Follow accepts at most 5001 gap IDs"));
    }
    for value in &body.gap_ids {
        id(value)?;
    }
    event_page(path, query, Some(body.gap_ids)).await
}

async fn event_page(
    path: PathBuf,
    query: EventsQuery,
    gap_ids: Option<Vec<String>>,
) -> std::result::Result<Json<Value>, ApiError> {
    let limit = query.limit.unwrap_or(200);
    if !(1..=1000).contains(&limit) {
        return Err(bad("Limit must be between 1 and 1000"));
    }
    if query.before.is_some() && query.after.is_some() {
        return Err(bad("Choose one event cursor"));
    }
    let before = query.before.as_deref().map(id).transpose()?;
    let after = query.after.as_deref().map(id).transpose()?;
    let gap_window = query.gap_window.as_deref().map(|window| {
        let (first, last) = window.split_once(':').ok_or_else(|| bad("Invalid gap window"))?;
        Ok::<_, ApiError>((id(first)?, id(last)?))
    }).transpose()?;
    let range = query.filters.range()?;
    let instance = query.filters.instance()?;
    tokio::task::spawn_blocking(move || -> std::result::Result<Json<Value>, ApiError> {
        let mut conn = open(&path).map_err(internal)?;
        let db = conn.transaction().map_err(internal)?;
        let (oldest, latest): (Option<i64>, Option<i64>) = db.query_row(
            "SELECT (SELECT id FROM events WHERE revision_target IS NULL ORDER BY id LIMIT 1),
                    (SELECT id FROM events WHERE revision_target IS NULL ORDER BY id DESC LIMIT 1)",
            [], |r| Ok((r.get(0)?, r.get(1)?))).map_err(internal)?;
        let upper: i64 = db.query_row("SELECT COALESCE(MAX(id),0) FROM events", [], |r| r.get(0)).map_err(internal)?;
        let sql = if after.is_some() {
            // Each revision advances the scan at its own ID but delivers the current
            // projection at the original row ID, including rows leaving the filter.
            format!("SELECT e.id, COALESCE(t.id,e.id), COALESCE(t.received_at,e.received_at),
                    COALESCE(t.message,e.message), CASE WHEN t.id IS NULL THEN e.raw_message ELSE t.raw_message END, t.id IS NOT NULL, {GAP_MARKER}
             FROM events e LEFT JOIN events t ON t.journal_id=e.journal_id AND t.position=e.revision_target
             WHERE e.id>?1 AND e.id<=?2 AND (e.revision_target IS NULL OR t.id IS NOT NULL) ORDER BY e.id")
        } else {
            let condition = if before.is_some() { "id<?1 AND id<=?2" } else { "id<=?2" };
            format!("SELECT id,id,received_at,message,raw_message,0,{GAP_MARKER} FROM events e WHERE revision_target IS NULL AND {condition} ORDER BY id DESC")
        };
        let mut statement = db.prepare(&sql).map_err(internal)?;
        let cursor = after.or(before);
        let mut rows = statement.query(params![cursor, upper]).map_err(internal)?;
        let mut events = Vec::new();
        let mut changes = Vec::new();
        let mut next = upper.max(after.unwrap_or(0));
        while let Some(row) = rows.next().map_err(internal)? {
            let mut value = event(row.get(1).map_err(internal)?, row.get(2).map_err(internal)?, row.get(3).map_err(internal)?, row.get(4).map_err(internal)?).map_err(internal)?;
            let matches = range.contains(value["received_at"].as_str().unwrap()).map_err(internal)? && query.filters.matches(&value["message"], instance.as_ref());
            if row.get::<_,bool>(5).map_err(internal)? {
                changes.push(json!({"id":value["id"],"event":matches.then_some(&value)}));
            } else if matches {
                if row.get::<_,bool>(6).map_err(internal)? { value["managed_gap"] = json!(true); }
                events.push(value);
            }
            if events.len() + changes.len() == limit {
                if after.is_some() { next = row.get(0).map_err(internal)?; }
                break;
            }
        }
        if after.is_none() { events.reverse(); }
        let mut page = json!({"events":events,"changes":changes,"next_id":next.to_string(),"oldest_id":oldest.map(|v| v.to_string()),"latest_id":latest.map(|v| v.to_string())});
        if let Some(ids) = gap_ids {
            let mut missing = db.prepare("SELECT r.value FROM json_each(?1) r WHERE NOT EXISTS (
                SELECT 1 FROM history_missing g JOIN events e ON e.id=g.id WHERE g.id=CAST(r.value AS INTEGER))").map_err(internal)?;
            let removed = missing.query_map([serde_json::to_string(&ids).map_err(internal)?], |r| r.get::<_, String>(0))
                .map_err(internal)?.collect::<rusqlite::Result<Vec<_>>>().map_err(internal)?;
            page["removed_gaps"] = json!(removed);
        }
        if let (Some((first, last)), Some(after)) = (gap_window, after) {
            if next > after {
                // Reconcile displayed retention gaps in the same snapshot as the new events.
                let mut gaps = db.prepare("SELECT g.id FROM history_missing g JOIN events e ON e.id=g.id WHERE g.id BETWEEN ?1 AND ?2").map_err(internal)?;
                let ids = gaps.query_map(params![first, last], |r| Ok(r.get::<_, i64>(0)?.to_string())).map_err(internal)?.collect::<rusqlite::Result<Vec<_>>>().map_err(internal)?;
                page["retained_gaps"] = json!(ids);
            }
        }
        Ok(Json(page))
    }).await.map_err(internal)?
}
async fn detail(
    State(path): State<PathBuf>,
    Path(value): Path<String>,
) -> std::result::Result<Json<Value>, ApiError> {
    let id = id(&value)?;
    tokio::task::spawn_blocking(move || {
        let db = open(&path).map_err(internal)?;
        let visible = visible_event_predicate();
        let row: Option<(String, String, Option<String>, bool)> = db
            .query_row(
                &format!("SELECT received_at,message,raw_message,{GAP_MARKER} FROM events e WHERE id=?1 AND {visible}"),
                [id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()
            .map_err(internal)?;
        let (received, message, raw, managed_gap) =
            row.ok_or_else(|| ApiError(StatusCode::NOT_FOUND, "Event not found".into()))?;
        let mut value = event(id, received, message, raw).map_err(internal)?;
        if managed_gap { value["managed_gap"] = json!(true); }
        Ok(Json(value))
    })
    .await
    .map_err(internal)?
}

async fn export(
    State(path): State<PathBuf>,
    query: std::result::Result<Query<Filters>, QueryRejection>,
) -> std::result::Result<Response, ApiError> {
    let Query(filters) = query.map_err(bad)?;
    let range = filters.range()?;
    let instance = filters.instance()?;
    let mut cursor = tokio::task::spawn_blocking(move || {
        ExportCursor::open(&path, true).map_err(internal)
    })
    .await
    .map_err(internal)??;
    let (sender, receiver) = tokio::sync::mpsc::channel(8);
    tokio::task::spawn_blocking(move || {
        let result = (|| -> Result<()> {
            while let Some((received, projection, raw)) = cursor.next_row()? {
                let message: Value = serde_json::from_str(&projection)?;
                if !range.contains(&received)? || !filters.matches(&message, instance.as_ref()) {
                    continue;
                }
                let raw = export_message(&raw)?;
                let line = format!(
                    "{{\"received_at\":{},\"message\":{}}}\n",
                    serde_json::to_string(&received)?,
                    raw
                );
                if sender
                    .blocking_send(Ok::<_, std::io::Error>(Bytes::from(line)))
                    .is_err()
                {
                    break;
                }
            }
            Ok(())
        })();
        if let Err(error) = result {
            let _ = sender.blocking_send(Err(std::io::Error::other(error.to_string())));
        }
    });
    Ok((
        [
            (header::CONTENT_TYPE, "application/x-ndjson"),
            (
                header::CONTENT_DISPOSITION,
                "attachment; filename=events.jsonl",
            ),
        ],
        Body::from_stream(ReceiverStream::new(receiver)),
    )
        .into_response())
}
async fn api_missing() -> ApiError {
    ApiError(StatusCode::NOT_FOUND, "API route not found".into())
}

async fn control_query(
    control: PathBuf,
    kind: &'static str,
) -> std::result::Result<Json<Value>, ApiError> {
    tokio::task::spawn_blocking(move || {
        use std::{
            io::{BufRead, BufReader, Read, Write},
            os::unix::net::UnixStream,
        };
        let unavailable = |error: Box<dyn std::error::Error>| {
            ApiError(StatusCode::SERVICE_UNAVAILABLE, error.to_string())
        };
        let query = || -> Result<Value> {
            let mut stream = UnixStream::connect(control)?;
            stream.set_read_timeout(Some(Duration::from_secs(if kind == "system.info.get" {
                50
            } else {
                8
            })))?;
            stream.set_write_timeout(Some(Duration::from_secs(2)))?;
            let mut bytes =
                serde_json::to_vec(&json!({"jsonrpc":"2.0","id":"web","method":kind,"params":{}}))?;
            bytes.push(b'\n');
            stream.write_all(&bytes)?;
            let mut line = String::new();
            BufReader::new(stream)
                .take((venera_debug_protocol::DEFAULT_MAX_LINE_BYTES + 1) as u64)
                .read_line(&mut line)?;
            if !line.ends_with('\n') {
                return Err("Live request ended before a complete response".into());
            }
            let response: Value = serde_json::from_str(&line)?;
            if let Some(result) = response.get("result") {
                let mut result = result.clone();
                if kind == "system.info.get" {
                    result["major"] = json!(1);
                    result["type"] = json!("system.info.result");
                    result["request_id"] = response.get("id").cloned().unwrap_or(json!("web"));
                    result["ok"] = json!(true);
                }
                Ok(result)
            } else if kind == "system.info.get" && response.get("error").is_some() {
                Ok(json!({
                    "major": 1,
                    "type": "system.info.result",
                    "request_id": response.get("id").cloned().unwrap_or(json!("web")),
                    "ok": false,
                    "error": response["error"],
                }))
            } else {
                Ok(response)
            }
        };
        query().map(Json).map_err(unavailable)
    })
    .await
    .map_err(internal)?
}

#[derive(Clone, Copy)]
struct LocalDestination {
    addr: Option<SocketAddr>,
}

impl Connected<IncomingStream<'_, TcpListener>> for LocalDestination {
    fn connect_info(stream: IncomingStream<'_, TcpListener>) -> Self {
        Self {
            addr: stream.io().local_addr().ok(),
        }
    }
}

fn matches_listener(authority: &Authority, addr: SocketAddr) -> bool {
    let host = authority.host();
    let port = match authority.as_str().strip_prefix(host) {
        Some("") => Some(80),
        Some(suffix) => suffix
            .strip_prefix(':')
            .filter(|port| port.bytes().all(|byte| byte.is_ascii_digit()))
            .and_then(|port| port.parse::<u16>().ok()),
        None => None,
    };
    if port != Some(addr.port()) {
        return false;
    }
    let ip = addr.ip().to_canonical();
    if host.eq_ignore_ascii_case("localhost") {
        return ip.is_loopback();
    }
    let host_ip = if let Some(host) = host
        .strip_prefix('[')
        .and_then(|host| host.strip_suffix(']'))
    {
        host.parse::<Ipv6Addr>().map(IpAddr::from)
    } else {
        host.parse::<Ipv4Addr>().map(IpAddr::from)
    };
    host_ip.is_ok_and(|host| host.to_canonical() == ip)
}

async fn require_dashboard_authority(
    State(listener): State<SocketAddr>,
    request: Request,
    next: Next,
) -> Response {
    let destination = if listener.ip().to_canonical().is_unspecified() {
        request
            .extensions()
            .get::<ConnectInfo<LocalDestination>>()
            .and_then(|info| info.0.addr)
    } else {
        Some(listener)
    };
    let mut hosts = request.headers().get_all(header::HOST).iter();
    let host = hosts
        .next()
        .and_then(|host| host.to_str().ok())
        .and_then(|host| host.parse::<Authority>().ok());
    if destination.is_some_and(|addr| {
        hosts.next().is_none()
            && host.is_some_and(|host| matches_listener(&host, addr))
            && request
                .uri()
                .authority()
                .is_none_or(|authority| matches_listener(authority, addr))
    }) {
        next.run(request).await
    } else {
        bad("Invalid dashboard authority").into_response()
    }
}

pub async fn serve(
    database: PathBuf,
    assets: PathBuf,
    listener: TcpListener,
    control: PathBuf,
    shutdown: tokio::sync::oneshot::Receiver<()>,
) -> Result<()> {
    let static_files = ServeDir::new(&assets).fallback(ServeFile::new(assets.join("index.html")));
    let system_control = control.clone();
    let connection_control = control;
    let app = Router::new()
        .route(
            "/api/system-info",
            get(move || control_query(system_control.clone(), "system.info.get")),
        )
        .route(
            "/api/connection",
            get(move || control_query(connection_control.clone(), "connection.get")),
        )
        .route(
            "/api/health",
            get(|| async { Json(json!({"status":"ok"})) }),
        )
        .route("/api/events", get(events))
        .route("/api/events/follow", post(follow))
        .route("/api/events/{id}", get(detail))
        .route("/api/export", get(export))
        .route("/api", get(api_missing))
        .route("/api/{*path}", get(api_missing))
        .method_not_allowed_fallback(|| async {
            ApiError(
                StatusCode::METHOD_NOT_ALLOWED,
                "Method not supported".into(),
            )
        })
        .fallback_service(static_files)
        .with_state(database);
    let addr = listener.local_addr()?;
    tracing::info!("Web dashboard listening at http://{addr}/");
    let app = app.layer(middleware::from_fn_with_state(
        addr,
        require_dashboard_authority,
    ));
    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<LocalDestination>(),
    )
    .with_graceful_shutdown(async {
        let _ = shutdown.await;
    })
    .await?;
    Ok(())
}
