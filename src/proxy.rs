//! Streaming proxy for Terabox direct links.
//!
//! Terabox download URLs reject browser requests without the right Referer /
//! User-Agent / cookies and they do not send CORS headers, so the browser
//! cannot play them directly. This module forwards the byte stream, including
//! HTTP Range requests, so the built-in player can seek.

use crate::{ApiError, AppState, terabox};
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
        "freeterabox.com",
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

/* ------------------------------------------------------------------ *
 * Login-free video streaming (HLS over the transcoded CDN rendition)
 * ------------------------------------------------------------------ */

#[derive(Deserialize)]
pub struct HlsQ {
    /// Full share id (`1…` form) used by `/api/shorturlinfo`.
    pub u: String,
    /// `fs_id` of the video inside that share.
    pub f: String,
    /// `"360"` to prefer the 360p rendition; otherwise 480p first.
    pub q: Option<String>,
    /// Original file name, used only by the download endpoint.
    pub name: Option<String>,
}

/// Serve an M3U8 that exposes the whole transcoded file through byte ranges.
pub async fn hls(
    State(state): State<AppState>,
    Query(q): Query<HlsQ>,
) -> Result<Response, ApiError> {
    let seg = state
        .tb
        .stream_segment(&q.u, &q.f, q.q.as_deref().unwrap_or(""))
        .await?;
    let seg_path = format!(
        "/api/hls/seg?{}",
        terabox::query(&[("u", &q.u), ("f", &q.f), ("q", q.q.as_deref().unwrap_or(""))])
    );
    let playlist = build_playlist(&seg, &seg_path);
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/vnd.apple.mpegurl")
        .header(header::CACHE_CONTROL, "private, max-age=0")
        .body(Body::from(playlist))
        .map_err(|e| ApiError::internal(format!("Could not build the playlist: {e}")))
}

/// Byte-range requests for the single media URL in the playlist above.
pub async fn hls_segment(
    State(state): State<AppState>,
    Query(q): Query<HlsQ>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let seg = state
        .tb
        .stream_segment(&q.u, &q.f, q.q.as_deref().unwrap_or(""))
        .await?;
    forward(&state, &seg.url, &headers, None).await
}

/// Full-file download of the transcoded rendition (attachment, Range aware).
///
/// When `ffmpeg` is available the MPEG-TS stream is remuxed to fragmented MP4
/// on the fly, so the saved file opens in normal phone galleries. Without
/// ffmpeg the raw `.ts` stream is returned instead.
pub async fn hls_file(
    State(state): State<AppState>,
    Query(q): Query<HlsQ>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let seg = state
        .tb
        .stream_segment(&q.u, &q.f, q.q.as_deref().unwrap_or(""))
        .await?;
    let wanted = q.name.filter(|n| !n.is_empty());
    let stem = wanted
        .as_deref()
        .map(strip_ext)
        .unwrap_or_else(|| q.f.clone());

    if let Some(ff) = ffmpeg_bin() {
        match remux_mp4(ff, &seg.url, &format!("{stem}.mp4")).await {
            Ok(resp) => return Ok(resp),
            Err(e) => {
                eprintln!("[teraplay] ffmpeg remux failed, serving TS: {e}");
            }
        }
    }

    let ts_name = format!("{stem}.ts");
    forward(&state, &seg.url, &headers, Some(&ts_name)).await
}

/// Remux the remote TS into a fragmented MP4 and stream it to the client.
async fn remux_mp4(ffmpeg: &str, url: &str, name: &str) -> Result<Response, String> {
    use std::process::Stdio;
    use tokio::process::Command;
    use tokio_util::io::ReaderStream;

    let mut child = Command::new(ffmpeg)
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-user_agent",
            terabox::UA,
            "-headers",
            "Referer: https://www.terabox.com/\r\n",
            "-rw_timeout",
            "60000000",
            "-err_detect",
            "ignore_err",
            "-fflags",
            "+discardcorrupt",
            "-i",
            url,
            "-c",
            "copy",
            "-bsf:a",
            "aac_adtstoasc",
            "-movflags",
            "frag_keyframe+empty_moov+default_base_moof",
            "-f",
            "mp4",
            "pipe:1",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("could not start ffmpeg: {e}"))?;

    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "ffmpeg produced no output pipe".to_string())?;
    tokio::spawn(async move {
        let _ = child.wait().await;
    });

    let encoded = utf8_percent_encode(name, NON_ALPHANUMERIC).to_string();
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "video/mp4")
        .header(
            header::CONTENT_DISPOSITION,
            format!("attachment; filename*=UTF-8''{encoded}"),
        )
        .header(header::CACHE_CONTROL, "no-store")
        .body(Body::from_stream(ReaderStream::new(stdout)))
        .map_err(|e| format!("could not build the response: {e}"))
}

/// Locate an ffmpeg binary once. `TERAPLAY_FFMPEG` overrides the PATH lookup.
fn ffmpeg_bin() -> Option<&'static str> {
    use std::process::Stdio;
    use std::sync::OnceLock;
    static BIN: OnceLock<Option<String>> = OnceLock::new();
    BIN.get_or_init(|| {
        let override_bin = std::env::var("TERAPLAY_FFMPEG")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        for candidate in override_bin.into_iter().chain(["ffmpeg".to_string()]) {
            let ok = std::process::Command::new(&candidate)
                .arg("-version")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .map(|s| s.success())
                .unwrap_or(false);
            if ok {
                return Some(candidate);
            }
        }
        None
    })
    .as_deref()
}

fn strip_ext(name: &str) -> String {
    match name.rsplit_once('.') {
        Some((stem, _)) if !stem.is_empty() => stem.to_string(),
        _ => name.to_string(),
    }
}

/// Stream an already-signed CDN URL through our origin, forwarding Range.
async fn forward(
    state: &AppState,
    url: &str,
    headers: &HeaderMap,
    attachment: Option<&str>,
) -> Result<Response, ApiError> {
    let mut req = state
        .tb
        .http()
        .get(url)
        .header("Referer", "https://www.terabox.com/")
        .header("Accept", "*/*")
        .header("Accept-Language", "en-US,en;q=0.9")
        // The shared client has a short API timeout; media chunks can be slow.
        .timeout(std::time::Duration::from_secs(600));
    if let Some(cookie) = state.tb.cookie() {
        req = req.header("Cookie", cookie);
    }
    if let Some(range) = headers.get(header::RANGE) {
        req = req.header(header::RANGE, range.clone());
    }
    let upstream = req
        .send()
        .await
        .map_err(|e| ApiError::internal(format!("Could not reach the media host: {e}")))?;

    let status = upstream.status();
    if !(status.is_success() || status == StatusCode::PARTIAL_CONTENT) {
        return Err(ApiError::not_found(format!(
            "The media host returned {status}. The stream may have expired; reload the page."
        )));
    }

    let mut out = Response::builder().status(status.as_u16());
    for h in [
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
    // Terabox labels the transcoded stream as octet-stream. Tell the player and
    // the browser it is MPEG-TS so MSE/hls.js and downloads handle it.
    out = out.header(header::CONTENT_TYPE, "video/mp2t");

    if let Some(name) = attachment {
        let encoded = utf8_percent_encode(name, NON_ALPHANUMERIC).to_string();
        out = out.header(
            header::CONTENT_DISPOSITION,
            format!("attachment; filename*=UTF-8''{encoded}"),
        );
    }
    out = out.header(header::CACHE_CONTROL, "private, max-age=60");

    out.body(Body::from_stream(upstream.bytes_stream()))
        .map_err(|e| ApiError::internal(format!("Could not build the response: {e}")))
}

/// Split the whole rendition into TS-packet-aligned byte ranges.
fn build_playlist(seg: &terabox::StreamSeg, segment_path: &str) -> String {
    // ~4.1 MB per range: few enough entries for a multi-GB file, large enough
    // that small clips are a single request.
    const CHUNK: u64 = 188 * 22_000;
    let total = seg.total.max(1);
    let mut chunks: Vec<(u64, u64)> = Vec::new();
    let mut off = 0u64;
    while off < total {
        let len = CHUNK.min(total - off);
        chunks.push((off, len));
        off += len;
    }

    let duration = if seg.duration > 0.0 { seg.duration } else { 10.0 };
    let mut entries: Vec<(f64, u64, u64)> = chunks
        .into_iter()
        .map(|(start, len)| {
            let share = len as f64 / total as f64;
            ((duration * share).max(0.05), start, len)
        })
        .collect();
    let max_dur = entries
        .iter()
        .map(|(d, _, _)| *d)
        .fold(0.0_f64, f64::max);

    let mut out = String::with_capacity(256 + entries.len() * 96);
    out.push_str("#EXTM3U\n#EXT-X-VERSION:4\n#EXT-X-PLAYLIST-TYPE:VOD\n");
    out.push_str(&format!(
        "#EXT-X-TARGETDURATION:{}\n#EXT-X-MEDIA-SEQUENCE:0\n",
        max_dur.ceil().max(1.0) as u64
    ));
    for (dur, start, len) in entries.drain(..) {
        out.push_str(&format!(
            "#EXTINF:{dur:.3},\n#EXT-X-BYTERANGE:{len}@{start}\n{segment_path}\n"
        ));
    }
    out.push_str("#EXT-X-ENDLIST\n");
    out
}

