//! Streaming proxy for Terabox direct links.
//!
//! Terabox download URLs reject browser requests without the right Referer /
//! User-Agent / cookies and they do not send CORS headers, so the browser
//! cannot play them directly. This module forwards the byte stream, including
//! HTTP Range requests, so the built-in player can seek.

use crate::{ApiError, AppState};
use axum::body::Body;
use axum::extract::{Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::Response;
use percent_encoding::{utf8_percent_encode, NON_ALPHANUMERIC};
use serde::Deserialize;

#[derive(Deserialize)]
pub struct MediaQ {
    /// Direct Terabox URL, percent-encoded.
    pub u: String,
    pub name: Option<String>,
    /// `1` = download (attachment), anything else = inline playback.
    pub dl: Option<u8>,
}

pub async fn media(
    State(state): State<AppState>,
    Query(q): Query<MediaQ>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let parsed =
        url::Url::parse(&q.u).map_err(|_| ApiError::bad("That media URL is not valid."))?;
    let host = parsed.host_str().unwrap_or("").to_ascii_lowercase();
    if !allowed_host(&host) {
        return Err(ApiError::bad("That media host is not allowed."));
    }

    let mut req = state
        .tb
        .http()
        .get(parsed.as_str())
        .header("Referer", "https://www.terabox.com/")
        .header("Accept", "*/*")
        .header("Accept-Language", "en-US,en;q=0.9");

    if let Some(range) = headers.get(header::RANGE) {
        req = req.header(header::RANGE, range.clone());
    }

    let upstream = req
        .send()
        .await
        .map_err(|e| ApiError::internal(format!("Could not reach Terabox: {e}")))?;

    let status = upstream.status();
    if !(status.is_success() || status == StatusCode::PARTIAL_CONTENT) {
        return Err(ApiError::not_found(format!(
            "Terabox returned {status} for this file. The link may have expired."
        )));
    }

    let mut out = Response::builder().status(status.as_u16());
    for h in [
        header::CONTENT_TYPE,
        header::CONTENT_LENGTH,
        header::CONTENT_RANGE,
        header::ACCEPT_RANGES,
        header::ETAG,
        header::LAST_MODIFIED,
    ] {
        if let Some(v) = upstream.headers().get(&h) {
            out = out.header(h, v.clone());
        }
    }

    let name = q.name.unwrap_or_else(|| "video.mp4".to_string());
    let encoded = utf8_percent_encode(&name, NON_ALPHANUMERIC).to_string();
    let disp = if q.dl.unwrap_or(0) == 1 {
        "attachment"
    } else {
        "inline"
    };
    out = out.header(
        header::CONTENT_DISPOSITION,
        format!("{disp}; filename*=UTF-8''{encoded}"),
    );
    out = out.header(header::CACHE_CONTROL, "private, max-age=0");

    let body = Body::from_stream(upstream.bytes_stream());
    out.body(body)
        .map_err(|e| ApiError::internal(format!("Could not build the response: {e}")))
}

fn allowed_host(host: &str) -> bool {
    const SUFFIXES: &[&str] = &[
        "terabox.com",
        "teraboxcdn.com",
        "terabox.app",
        "teraboxapp.com",
        "1024terabox.com",
        "4funbox.com",
        "dubox.com",
    ];
    SUFFIXES
        .iter()
        .any(|suffix| host == *suffix || host.ends_with(&format!(".{suffix}")))
}
