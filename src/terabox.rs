//! Terabox share-link reader.
//!
//! The request flow below was observed with REA against the live web share
//! page (`https://www.terabox.com/sharing/link?surl=...`). See
//! `docs/terabox-api.md` for the captured evidence and the exact query names.
//!
//! Only public share links are read: no account, no cookies from a user, no
//! download counters, no ads.

use anyhow::{anyhow, Context, Result};
use regex::Regex;
use reqwest::Client;
use serde_json::{json, Value};
use std::time::{Duration, Instant};
use tokio::sync::RwLock;

pub const APP_ID: &str = "250528";
pub const UA: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/158.0.0.0 Safari/537.36";

const TOKEN_TTL: Duration = Duration::from_secs(600);
const API_BASE: &str = "https://www.terabox.com";

pub fn build_client() -> Client {
    Client::builder()
        .user_agent(UA)
        .cookie_store(true)
        .timeout(Duration::from_secs(30))
        .redirect(reqwest::redirect::Policy::limited(10))
        .build()
        .expect("failed to build HTTP client")
}

pub struct Terabox {
    client: Client,
    token: RwLock<Option<(String, Instant)>>,
}

impl Terabox {
    pub fn new(client: Client) -> Self {
        Self {
            client,
            token: RwLock::new(None),
        }
    }

    pub fn http(&self) -> &Client {
        &self.client
    }

    /// Resolve a share link into a normalised description the browser can use.
    pub async fn resolve(&self, input: &str) -> Result<Value> {
        let raw = parse_share_id(input)
            .ok_or_else(|| anyhow!("That does not look like a Terabox share link."))?;
        // The share page loads fine even for a bogus id, so the token is safe to
        // grab up front. The exact `shorturl` form Terabox expects varies between
        // link styles (the observed page prepended a `1` to the `surl` value), so
        // try each candidate and keep the first that the API accepts.
        let token = self.js_token(&raw).await?;

        let mut chosen: Option<(String, Value)> = None;
        let mut last_error: Option<anyhow::Error> = None;

        for cand in surl_candidates(&raw) {
            match self
                .api(
                    "/api/shorturlinfo",
                    &[
                        ("shorturl", cand.clone()),
                        ("root", "1".into()),
                        ("scene", "".into()),
                        ("dp-logid", dp_logid()),
                    ],
                    &token,
                )
                .await
            {
                Ok(info) => {
                    if errno_of(&info) == 0 {
                        chosen = Some((cand, info));
                        break;
                    }
                    last_error = Some(anyhow!(
                        "{} (errno {} from shorturlinfo)",
                        errmsg_of(&info),
                        errno_of(&info)
                    ));
                }
                Err(e) => last_error = Some(e),
            }
        }

        let (surl, info) = chosen.ok_or_else(|| {
            last_error.unwrap_or_else(|| {
                anyhow!("Terabox did not recognise that share link. It may be private or expired.")
            })
        })?;

        let mut files = files_from(&info, &surl);
        let mut is_folder = info
            .get("list")
            .and_then(Value::as_array)
            .map(|l| l.iter().any(|f| f.get("isdir").and_then(Value::as_i64) == Some(1)))
            .unwrap_or(false);

        // Some shares return only the top entry through shorturlinfo; fall back
        // to the paginated listing so folder shares always render.
        if files.is_empty() || (files.len() == 1 && files[0]["isdir"] == json!(true)) {
            if let Ok(list) = self.list(&surl, "", 1, 100).await {
                if !list.is_empty() {
                    files = files_from_list(&list, &surl);
                    is_folder = list
                        .iter()
                        .any(|f| f.get("isdir").and_then(Value::as_i64) == Some(1));
                }
            }
        }

        let title = info
            .get("share_title")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .or_else(|| {
                files
                    .iter()
                    .find(|f| f["isdir"] == json!(false))
                    .and_then(|f| f["name"].as_str())
                    .map(str::to_owned)
            })
            .unwrap_or_else(|| "Shared files".to_string());

        Ok(json!({
            "surl": surl,
            "title": title,
            "shareid": info.get("shareid").cloned().unwrap_or(Value::Null),
            "uk": info.get("uk").cloned().unwrap_or(Value::Null),
            "is_folder": is_folder,
            "files": files,
        }))
    }

    /// List a folder (or the root of a folder share).
    pub async fn list(&self, surl: &str, dir: &str, page: u32, num: u32) -> Result<Vec<Value>> {
        let token = self.js_token(surl).await?;
        let mut params = vec![
            ("shorturl", surl.to_string()),
            ("root", "1".into()),
            ("page", page.max(1).to_string()),
            ("num", num.clamp(1, 200).to_string()),
            ("by", "time".into()),
            ("order", "desc".into()),
            ("scene", "".into()),
            ("dp-logid", dp_logid()),
        ];
        if !dir.is_empty() && dir != "/" {
            params.push(("dir", dir.to_string()));
        }
        let v = self.api("/share/list", &params, &token).await?;
        check_errno(&v, "share/list")?;
        Ok(v.get("list")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default())
    }

    /// Resolve the direct media URL for one file id.
    pub async fn file_dlink(&self, surl: &str, fs_id: i64) -> Result<String> {
        let token = self.js_token(surl).await?;
        let target = serde_json::to_string(&[fs_id.to_string()])?;
        let v = self
            .api(
                "/api/filemetas",
                &[
                    ("target", target),
                    ("dlink", "1".into()),
                    ("shorturl", surl.to_string()),
                    ("root", "1".into()),
                    ("scene", "".into()),
                    ("dp-logid", dp_logid()),
                ],
                &token,
            )
            .await?;
        check_errno(&v, "filemetas")?;

        if let Some(info) = v.get("info").and_then(Value::as_array) {
            for item in info {
                if let Some(d) = item.get("dlink").and_then(Value::as_str) {
                    if !d.is_empty() {
                        return Ok(d.to_string());
                    }
                }
            }
        }
        if let Some(list) = v.get("dlink").and_then(Value::as_array) {
            for item in list {
                if let Some(d) = item.as_str() {
                    if !d.is_empty() {
                        return Ok(d.to_string());
                    }
                }
            }
        }
        Err(anyhow!(
            "Terabox did not return a direct link for this file (it may be unavailable or require login)."
        ))
    }

    async fn api(
        &self,
        path: &str,
        extra: &[(&str, String)],
        token: &str,
    ) -> Result<Value> {
        let mut params: Vec<(String, String)> = vec![
            ("app_id".into(), APP_ID.to_string()),
            ("web".into(), "1".into()),
            ("channel".into(), "dubox".into()),
            ("clienttype".into(), "0".into()),
            ("jsToken".into(), token.to_string()),
            ("clientfrom".into(), "h5".into()),
            ("psign".into(), "0".into()),
        ];
        for (k, v) in extra {
            params.push(((*k).to_string(), v.clone()));
        }

        let url = format!("{API_BASE}{path}");
        let resp = self
            .client
            .get(&url)
            .query(&params)
            .header("Referer", "https://www.terabox.com/")
            .header("Accept", "application/json, text/plain, */*")
            .header("Accept-Language", "en-US,en;q=0.9")
            .send()
            .await
            .with_context(|| format!("request to {path} failed"))?;

        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        if !status.is_success() {
            return Err(anyhow!(
                "Terabox {path} returned HTTP {status}: {}",
                truncate(&text, 240)
            ));
        }
        serde_json::from_str(&text)
            .with_context(|| format!("Terabox {path} returned invalid JSON: {}", truncate(&text, 240)))
    }

    /// Read `window.jsToken` from the share page. It is injected inline as a
    /// URL-encoded `fn("%TOKEN%")` call.
    async fn js_token(&self, surl: &str) -> Result<String> {
        if let Some((token, at)) = self.token.read().await.as_ref() {
            if at.elapsed() < TOKEN_TTL {
                return Ok(token.clone());
            }
        }

        let page_url = format!("{API_BASE}/sharing/link?surl={surl}");
        let html = self
            .client
            .get(&page_url)
            .header("Accept", "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8")
            .header("Accept-Language", "en-US,en;q=0.9")
            .send()
            .await
            .context("could not open the Terabox share page")?
            .text()
            .await?;

        let encoded = Regex::new(r#"fn%28%22([0-9A-Fa-f]{64,})%22%29"#)?;
        let plain = Regex::new(r#"window\.jsToken\s*=\s*["']([^"']{32,})["']"#)?;
        let token = encoded
            .captures(&html)
            .or_else(|| plain.captures(&html))
            .map(|c| c[1].to_string())
            .ok_or_else(|| anyhow!("Could not read the Terabox session token (page layout may have changed)."))?;

        *self.token.write().await = Some((token.clone(), Instant::now()));
        Ok(token)
    }
}

/// Accepts `/s/<id>`, `/sharing/link?surl=<id>`, `/wap/share/filelist?surl=<id>`
/// and a bare id. Returns the raw share id exactly as it appears in the link.
pub fn parse_share_id(input: &str) -> Option<String> {
    let s = input.trim();
    if s.is_empty() {
        return None;
    }

    let raw = if let Ok(u) = url::Url::parse(s) {
        let mut found = None;
        for (k, v) in u.query_pairs() {
            if k.eq_ignore_ascii_case("surl") {
                found = Some(v.to_string());
                break;
            }
        }
        if found.is_none() {
            let path = u.path();
            for marker in ["/s/", "/share/"] {
                if let Some(i) = path.find(marker) {
                    let rest = &path[i + marker.len()..];
                    let rest = rest.split(['/', '?', '#']).next().unwrap_or(rest);
                    if !rest.is_empty() {
                        found = Some(rest.to_string());
                        break;
                    }
                }
            }
        }
        found?
    } else {
        s.to_string()
    };

    let raw = raw.trim().trim_matches('/');
    if raw.is_empty() || raw.len() > 128 {
        return None;
    }
    if !raw
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        return None;
    }
    Some(raw.to_string())
}

/// Candidate `shorturl` spellings, in the order to try them. The observed web
/// app prepended a `1` to the `surl` query value; other link styles already
/// carry it in the path. Testing shows which one the API accepts.
pub fn surl_candidates(raw: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut push = |v: String| {
        if !v.is_empty() && !out.contains(&v) {
            out.push(v);
        }
    };
    push(raw.to_string());
    push(format!("1{raw}"));
    let stripped = raw.strip_prefix('1').unwrap_or(raw);
    push(format!("1{stripped}"));
    out
}

fn errno_of(v: &Value) -> i64 {
    v.get("errno").and_then(Value::as_i64).unwrap_or(0)
}

fn errmsg_of(v: &Value) -> &str {
    v.get("errmsg")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or("Terabox rejected the request")
}

fn check_errno(v: &Value, op: &str) -> Result<()> {
    let errno = errno_of(v);
    if errno == 0 {
        return Ok(());
    }
    Err(anyhow!("{} (errno {errno} from {op})", errmsg_of(v)))
}

fn files_from(share: &Value, surl: &str) -> Vec<Value> {
    share
        .get("list")
        .and_then(Value::as_array)
        .map(|list| files_from_list(list, surl))
        .unwrap_or_default()
}

fn files_from_list(list: &[Value], surl: &str) -> Vec<Value> {
    normalize_files(list, surl)
}

/// Turn raw `/share/list` entries into the shape the browser expects.
pub fn normalize_files(list: &[Value], surl: &str) -> Vec<Value> {
    list.iter().map(|f| client_file(f, surl)).collect()
}

fn client_file(f: &Value, surl: &str) -> Value {
    let fs_id = f.get("fs_id").and_then(Value::as_i64).unwrap_or(0);
    let name = f
        .get("server_filename")
        .or_else(|| f.get("filename"))
        .and_then(Value::as_str)
        .unwrap_or("file");
    let path = f.get("path").and_then(Value::as_str).unwrap_or("");
    let size = f.get("size").and_then(Value::as_u64).unwrap_or(0);
    let isdir = f.get("isdir").and_then(Value::as_i64) == Some(1);
    let thumb = f
        .get("thumbs")
        .and_then(|t| {
            t.get("url1")
                .or_else(|| t.get("url2"))
                .or_else(|| t.get("url3"))
        })
        .and_then(Value::as_str)
        .unwrap_or("");

    let dlink = f
        .get("dlink")
        .and_then(Value::as_str)
        .filter(|d| !d.is_empty());

    let thumb_val = if thumb.is_empty() {
        Value::Null
    } else {
        Value::String(media_url(thumb, "thumb.jpg", false))
    };
    let is_video = !isdir && is_video_name(name);
    let play_val = if is_video {
        dlink
            .map(|d| Value::String(media_url(d, name, false)))
            .unwrap_or(Value::Null)
    } else {
        Value::Null
    };
    let download_val = dlink
        .map(|d| Value::String(media_url(d, name, true)))
        .unwrap_or(Value::Null);

    json!({
        "fs_id": fs_id,
        "name": name,
        "path": path,
        "size": size,
        "isdir": isdir,
        "is_video": is_video,
        "thumb": thumb_val,
        "play_url": play_val,
        "download_url": download_val,
        "needs_link": dlink.is_none() && !isdir,
        "surl": surl,
    })
}

pub fn media_url(dlink: &str, name: &str, download: bool) -> String {
    let q = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("u", dlink)
        .append_pair("name", name)
        .append_pair("dl", if download { "1" } else { "0" })
        .finish();
    format!("/api/media?{q}")
}

pub fn is_video_name(name: &str) -> bool {
    let ext = name.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    matches!(
        ext.as_str(),
        "mp4" | "mkv" | "webm" | "mov" | "m4v" | "avi" | "ts" | "m2ts" | "flv" | "wmv"
            | "mpg" | "mpeg" | "3gp" | "ogv" | "m3u8"
    )
}

fn dp_logid() -> String {
    // A plausible 20-digit log id; the endpoint accepts one per request.
    let n = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("{:020}", n % 10_000_000_000_000_000_000u128)
}

fn truncate(s: &str, max: usize) -> String {
    s.chars().take(max).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_share_forms() {
        assert_eq!(
            parse_share_id("https://www.terabox.com/s/1AbCdEf").as_deref(),
            Some("1AbCdEf")
        );
        assert_eq!(
            parse_share_id("https://1024terabox.com/sharing/link?surl=1AbCdEf").as_deref(),
            Some("1AbCdEf")
        );
        assert_eq!(parse_share_id("AbCdEf").as_deref(), Some("AbCdEf"));
        assert_eq!(parse_share_id(""), None);
        assert_eq!(parse_share_id("not a link"), None);
    }

    #[test]
    fn builds_surl_candidates() {
        // A `/s/1…` link keeps its id and also offers the doubled form.
        assert_eq!(
            surl_candidates("1AbCdEf"),
            vec!["1AbCdEf".to_string(), "11AbCdEf".to_string()]
        );
        // An id without the leading 1 offers the prefixed form.
        assert_eq!(
            surl_candidates("AbCdEf"),
            vec!["AbCdEf".to_string(), "1AbCdEf".to_string()]
        );
    }

    #[test]
    fn detects_video_names() {
        assert!(is_video_name("Movie.Final.MP4"));
        assert!(is_video_name("clip.webm"));
        assert!(!is_video_name("notes.pdf"));
    }
}
