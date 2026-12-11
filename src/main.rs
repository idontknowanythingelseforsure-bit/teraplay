mod proxy;
mod terabox;

use axum::{
    extract::{Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::Arc;
use tower_http::{
    services::{ServeDir, ServeFile},
    trace::TraceLayer,
};

#[derive(Clone)]
pub struct AppState {
    pub tb: Arc<terabox::Terabox>,
}

#[derive(Debug)]
pub struct ApiError {
    status: StatusCode,
    message: String,
}

impl ApiError {
    pub fn bad(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            message: message.into(),
        }
    }

    pub fn internal(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::BAD_GATEWAY,
            message: message.into(),
        }
    }

    /// A client-visible failure (bad/expired/private share). Uses a 4xx so
    /// reverse proxies such as Cloudflare pass our JSON through instead of
    /// substituting their own 5xx error page.
    pub fn not_found(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::NOT_FOUND,
            message: message.into(),
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.status, Json(json!({ "error": self.message }))).into_response()
    }
}

impl From<anyhow::Error> for ApiError {
    fn from(err: anyhow::Error) -> Self {
        // Resolver failures are almost always the share itself (not found,
        // private, expired, bad token). 422 is client-actionable and survives
        // reverse proxies that rewrite 5xx responses.
        Self {
            status: StatusCode::UNPROCESSABLE_ENTITY,
            message: err.to_string(),
        }
    }
}

#[derive(Deserialize)]
struct ResolveReq {
    url: String,
}

#[derive(Deserialize)]
struct ListQ {
    surl: String,
    #[serde(default)]
    dir: String,
    page: Option<u32>,
    num: Option<u32>,
}

#[derive(Deserialize)]
struct FileQ {
    surl: String,
    fs_id: i64,
    name: Option<String>,
}

async fn health() -> Json<Value> {
    Json(json!({ "ok": true, "service": "teraplay", "version": env!("CARGO_PKG_VERSION") }))
}

async fn resolve(
    State(state): State<AppState>,
    Json(req): Json<ResolveReq>,
) -> Result<Json<Value>, ApiError> {
    if req.url.trim().is_empty() {
        return Err(ApiError::bad("Paste a Terabox share link first."));
    }
    let out = state.tb.resolve(&req.url).await?;
    Ok(Json(out))
}

async fn list(
    State(state): State<AppState>,
    Query(q): Query<ListQ>,
) -> Result<Json<Value>, ApiError> {
    let raw = state
        .tb
        .list(&q.surl, &q.dir, q.page.unwrap_or(1), q.num.unwrap_or(100))
        .await?;
    let files = terabox::normalize_files(&raw, &q.surl);
    Ok(Json(json!({ "surl": q.surl, "dir": q.dir, "files": files })))
}

async fn file(
    State(state): State<AppState>,
    Query(q): Query<FileQ>,
) -> Result<Json<Value>, ApiError> {
    let dlink = state.tb.file_dlink(&q.surl, q.fs_id).await?;
    let name = q
        .name
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| format!("{}.mp4", q.fs_id));
    Ok(Json(json!({
        "play_url": terabox::media_url(&dlink, &name, false),
        "download_url": terabox::media_url(&dlink, &name, true),
    })))
}

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "teraplay=info,tower_http=warn".into()),
        )
        .init();

    let web = std::env::var("TERAPLAY_WEB").unwrap_or_else(|_| "web".to_string());
    let index = format!("{web}/index.html");
    let serve = ServeDir::new(&web).not_found_service(ServeFile::new(&index));

    let state = AppState {
        tb: Arc::new(terabox::Terabox::new(terabox::build_client())),
    };

    let app = Router::new()
        .route("/api/health", get(health))
        .route("/api/resolve", post(resolve))
        .route("/api/list", get(list))
        .route("/api/file", get(file))
        .route("/api/media", get(proxy::media))
        .route("/api/hls", get(proxy::hls))
        .route("/api/hls/seg", get(proxy::hls_segment))
        .route("/api/hls/file", get(proxy::hls_file))
        .fallback_service(serve)
        .layer(TraceLayer::new_for_http())
        .with_state(state);

    // Hosts like Render inject `PORT`; Fly/local can use TERAPLAY_ADDR.
    let addr = match std::env::var("PORT") {
        Ok(p) if !p.is_empty() => format!("0.0.0.0:{p}"),
        _ => std::env::var("TERAPLAY_ADDR").unwrap_or_else(|_| "127.0.0.1:8787".to_string()),
    };
    let listener = tokio::net::TcpListener::bind(&addr)
        .await
        .unwrap_or_else(|e| panic!("cannot bind {addr}: {e}"));
    tracing::info!("TeraPlay listening on http://{addr}");
    if let Err(e) = axum::serve(listener, app).await {
        tracing::error!("server stopped: {e}");
    }
}
