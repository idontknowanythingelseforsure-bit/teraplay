//! TeraPlay Telegram bot (Option A: inline playback, files up to ~50 MB).
//!
//! Send a public Terabox share link to the bot and it downloads the file and
//! re-uploads it into the chat, so Telegram shows its inline video player.
//!
//! Run:
//!   $env:TELEGRAM_BOT_TOKEN="123:abc"; cargo run --release --bin terabot
//! or put the token in `telegram-token.txt` next to the project.

#[path = "../terabox.rs"]
mod terabox;

use anyhow::{anyhow, Result};
use reqwest::multipart::{Form, Part};
use reqwest::Client;
use serde_json::{json, Value};
use std::time::Duration;
use tokio::time::sleep;

const TG: &str = "https://api.telegram.org";
const MAX_BYTES: u64 = 50 * 1024 * 1024; // cloud Bot API upload cap
const UA_REFERER: &str = "https://www.terabox.com/";

struct Bot {
    http: Client,
    token: String,
    tb: terabox::Terabox,
}

impl Bot {
    fn new(token: String) -> Self {
        let http = Client::builder()
            .timeout(Duration::from_secs(300))
            .build()
            .expect("build http client");
        Self {
            http,
            token,
            tb: terabox::Terabox::new(terabox::build_client()),
        }
    }

    fn api(&self, method: &str) -> String {
        format!("{TG}/bot{}/{}", self.token, method)
    }

    async fn get_me(&self) -> Result<String> {
        let v: Value = self.http.get(self.api("getMe")).send().await?.json().await?;
        Ok(v["result"]["username"].as_str().unwrap_or("bot").to_string())
    }

    async fn send_message(&self, chat_id: i64, text: &str) -> Result<()> {
        let resp = self
            .http
            .post(self.api("sendMessage"))
            .json(&json!({
                "chat_id": chat_id,
                "text": text,
                "disable_web_page_preview": true,
            }))
            .send()
            .await?;
        if !resp.status().is_success() {
            let t = resp.text().await.unwrap_or_default();
            return Err(anyhow!("sendMessage failed: {t}"));
        }
        Ok(())
    }

    async fn chat_action(&self, chat_id: i64, action: &str) {
        let _ = self
            .http
            .post(self.api("sendChatAction"))
            .json(&json!({ "chat_id": chat_id, "action": action }))
            .send()
            .await;
    }

    async fn send_media(&self, chat_id: i64, data: Vec<u8>, name: &str, caption: &str, video: bool) -> Result<()> {
        let mime = if video { "video/mp4" } else { "application/octet-stream" };
        let field = if video { "video" } else { "document" };
        let part = Part::bytes(data)
            .file_name(name.to_string())
            .mime_str(mime)?;

        let mut form = Form::new()
            .text("chat_id", chat_id.to_string())
            .text("caption", truncate(caption, 1000));
        if video {
            form = form.text("supports_streaming", "true");
        }
        let form = form.part(field.to_string(), part);

        let method = if video { "sendVideo" } else { "sendDocument" };
        let resp = self.http.post(self.api(method)).multipart(form).send().await?;
        if !resp.status().is_success() {
            let t = resp.text().await.unwrap_or_default();
            return Err(anyhow!("{method} failed: {}", truncate(&t, 400)));
        }
        Ok(())
    }

    /// Fetch a media URL (direct link or transcoded CDN URL) into memory,
    /// refusing anything larger than the Telegram upload cap.
    async fn download(&self, url: &str) -> Result<Vec<u8>> {
        let mut req = self
            .tb
            .http()
            .get(url)
            .header("Referer", UA_REFERER)
            .header("Accept", "*/*")
            .timeout(Duration::from_secs(600));
        if let Some(cookie) = self.tb.cookie() {
            req = req.header("Cookie", cookie);
        }
        let resp = req.send().await?;
        let status = resp.status();
        if !status.is_success() && status.as_u16() != 206 {
            return Err(anyhow!("Terabox returned HTTP {status} for the file"));
        }
        if let Some(len) = resp.content_length() {
            if len > MAX_BYTES {
                return Err(anyhow!("file is {:.1} MB — over the 50 MB limit", len as f64 / 1048576.0));
            }
        }
        let bytes = resp.bytes().await?;
        if bytes.len() as u64 > MAX_BYTES {
            return Err(anyhow!(
                "file is {:.1} MB — over the 50 MB limit",
                bytes.len() as f64 / 1048576.0
            ));
        }
        Ok(bytes.to_vec())
    }

    async fn handle_link(&self, chat_id: i64, text: &str) {
        if let Err(e) = self.process_link(chat_id, text).await {
            let _ = self
                .send_message(chat_id, &format!("⚠️ {e}"))
                .await;
        }
    }

    async fn process_link(&self, chat_id: i64, text: &str) -> Result<()> {
        self.send_message(chat_id, "🔎 Reading the share…").await?;

        let share = self.tb.resolve(text).await?;
        let surl = share["surl"].as_str().unwrap_or_default().to_string();
        let files = share["files"].as_array().cloned().unwrap_or_default();

        // Prefer the first real video, else the first file.
        let pick = files
            .iter()
            .find(|f| f["isdir"] == json!(false) && f["is_video"] == json!(true))
            .or_else(|| files.iter().find(|f| f["isdir"] == json!(false)));

        let Some(file) = pick else {
            let _ = self
                .send_message(
                    chat_id,
                    "This share has no single file to play (it looks like a folder).\n\nOpen it in the web app to browse folders, or send a link to one specific file.",
                )
                .await;
            return Ok(());
        };

        let fs_id = file["fs_id"].as_i64().unwrap_or(0);
        let name = file["name"].as_str().unwrap_or("video.mp4").to_string();
        let size = file["size"].as_u64().unwrap_or(0);
        let is_video = file["is_video"] == json!(true);

        if !is_video && size > MAX_BYTES {
            self.send_message(
                chat_id,
                &format!(
                    "🎬 {name}\nSize: {:.1} MB — over the 50 MB limit for Option A.\n\nUse the web app to stream/download it, or ask me to set up Option B (up to 2 GB).",
                    size as f64 / 1048576.0
                ),
            )
            .await?;
            return Ok(());
        }

        // Videos are fetched from Terabox's transcoded HLS rendition, which
        // works for guests. The transcoded copy is usually far smaller than the
        // original file, so check that size instead of the share metadata.
        if is_video {
            let seg = self.tb.stream_segment(&surl, &fs_id.to_string(), "").await?;
            if seg.total > MAX_BYTES {
                self.send_message(
                    chat_id,
                    &format!(
                        "🎬 {name}\nTranscoded size: {:.1} MB — over the 50 MB limit for Option A.\n\nUse the web app to stream/download it, or ask me to set up Option B (up to 2 GB).",
                        seg.total as f64 / 1048576.0
                    ),
                )
                .await?;
                return Ok(());
            }

            self.chat_action(chat_id, "upload_video").await;
            let ts = self.download(&seg.url).await?;
            let stem = strip_ext(&name);

            // Phones open MP4 far more reliably than MPEG-TS; remux when ffmpeg
            // is available and fall back to the raw stream otherwise.
            match remux_mp4(&ts).await {
                Some(mp4) => {
                    let caption = format!("{name}\n{:.1} MB · {}p", mp4.len() as f64 / 1048576.0, quality_label(&seg.quality));
                    self.send_media(chat_id, mp4, &format!("{stem}.mp4"), &caption, true)
                        .await?;
                }
                None => {
                    let caption = format!("{name}\n{:.1} MB · MPEG-TS (install ffmpeg for MP4)", ts.len() as f64 / 1048576.0);
                    self.send_media(chat_id, ts, &format!("{stem}.ts"), &caption, false)
                        .await?;
                }
            }
            return Ok(());
        }

        let dlink = self.tb.file_dlink(&surl, fs_id).await?;

        self.chat_action(chat_id, "upload_document").await;

        let data = self.download(&dlink).await?;
        let caption = format!("{name}\n{:.1} MB", data.len() as f64 / 1048576.0);
        self.send_media(chat_id, data, &name, &caption, false).await?;
        Ok(())
    }

    async fn handle_message(&self, chat_id: i64, from_bot: bool, text: &str) {
        if from_bot {
            return;
        }
        let t = text.trim();
        if t.is_empty() {
            return;
        }
        if t.starts_with("/start") || t.starts_with("/help") {
            let _ = self
                .send_message(
                    chat_id,
                    "👋 Send me a public TeraBox share link and I'll post the video here so you can play it in Telegram.\n\nExample:\nhttps://www.terabox.com/s/1AbCdEf…\n\nLimit: files up to ~50 MB (Option A).",
                )
                .await;
            return;
        }
        if looks_like_link(t) {
            self.handle_link(chat_id, t).await;
        } else {
            let _ = self
                .send_message(chat_id, "Send a TeraBox share link (it should contain terabox.com).")
                .await;
        }
    }

    async fn run(&self) -> Result<()> {
        let mut offset: i64 = 0;
        loop {
            let resp = self
                .http
                .get(self.api("getUpdates"))
                .query(&[
                    ("timeout", "30".to_string()),
                    ("offset", offset.to_string()),
                    ("allowed_updates", "[\"message\"]".to_string()),
                ])
                .send()
                .await;

            let v: Value = match resp {
                Ok(r) => match r.json().await {
                    Ok(v) => v,
                    Err(_) => {
                        sleep(Duration::from_secs(3)).await;
                        continue;
                    }
                },
                Err(_) => {
                    sleep(Duration::from_secs(3)).await;
                    continue;
                }
            };

            if v["ok"] != json!(true) {
                sleep(Duration::from_secs(3)).await;
                continue;
            }

            let updates = v["result"].as_array().cloned().unwrap_or_default();
            for u in updates {
                if let Some(id) = u["update_id"].as_i64() {
                    offset = id + 1;
                }
                let Some(msg) = u.get("message") else { continue };
                let chat_id = msg["chat"]["id"].as_i64().unwrap_or(0);
                let from_bot = msg["from"]["is_bot"].as_bool().unwrap_or(false);
                let text = msg["text"].as_str().unwrap_or_default().to_string();
                self.handle_message(chat_id, from_bot, &text).await;
            }
        }
    }
}

fn looks_like_link(t: &str) -> bool {
    let l = t.to_lowercase();
    l.contains("terabox")
        || l.contains("1024terabox")
        || l.contains("4funbox")
        || l.contains("dubox")
        || l.contains("terabox.app")
        || l.contains("surl=")
        || (l.contains("http") && l.contains("/s/"))
}

/// Drop the final extension from a file name.
fn strip_ext(name: &str) -> String {
    match name.rsplit_once('.') {
        Some((stem, _)) if !stem.is_empty() => stem.to_string(),
        _ => name.to_string(),
    }
}

/// Turn `M3U8_AUTO_480` into a short label for the caption.
fn quality_label(quality: &str) -> String {
    quality
        .rsplit_once('_')
        .map(|(_, h)| h.to_string())
        .unwrap_or_else(|| quality.to_string())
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

/// Remux in-memory MPEG-TS to a fragmented MP4. Returns `None` when ffmpeg is
/// missing or the remux fails, so the caller can fall back to the raw stream.
///
/// Data is piped through stdin/stdout so no temporary files are needed (the
/// sandboxed temp directory is not always writable for child processes).
async fn remux_mp4(ts: &[u8]) -> Option<Vec<u8>> {
    use std::process::Stdio;
    use tokio::io::AsyncWriteExt;
    use tokio::process::Command;

    let ff = ffmpeg_bin()?;
    let mut child = Command::new(ff)
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "mpegts",
            "-i",
            "pipe:0",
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
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| eprintln!("[terabot] could not start ffmpeg: {e}"))
        .ok()?;

    let mut stdin = child.stdin.take()?;
    let input = ts.to_vec();
    let writer = tokio::spawn(async move {
        let _ = stdin.write_all(&input).await;
        let _ = stdin.shutdown().await;
    });

    let out = child.wait_with_output().await.ok()?;
    let _ = writer.await;

    if !out.status.success() {
        eprintln!(
            "[terabot] ffmpeg failed ({}): {}",
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        );
        return None;
    }
    if out.stdout.is_empty() {
        eprintln!("[terabot] ffmpeg produced no output");
        return None;
    }
    Some(out.stdout)
}

fn truncate(s: &str, max: usize) -> String {
    s.chars().take(max).collect()
}

fn read_token() -> Option<String> {
    if let Ok(t) = std::env::var("TELEGRAM_BOT_TOKEN") {
        if !t.trim().is_empty() {
            return Some(t.trim().to_string());
        }
    }
    std::fs::read_to_string("telegram-token.txt")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

#[tokio::main]
async fn main() -> Result<()> {
    // Diagnostic mode: `terabot --selftest <share-link> [out.mp4]` exercises the
    // resolve → stream → remux pipeline without contacting Telegram.
    let args: Vec<String> = std::env::args().collect();
    if args.len() >= 3 && args[1] == "--selftest" {
        let bot = Bot::new(String::new());
        let share = bot.tb.resolve(&args[2]).await?;
        let surl = share["surl"].as_str().unwrap_or_default().to_string();
        let files = share["files"].as_array().cloned().unwrap_or_default();
        let file = files
            .iter()
            .find(|f| f["is_video"] == json!(true))
            .or_else(|| files.first())
            .ok_or_else(|| anyhow!("no files in share"))?;
        let fs_id = file["fs_id"].as_i64().unwrap_or(0).to_string();
        let name = file["name"].as_str().unwrap_or("video.mp4").to_string();
        let seg = bot.tb.stream_segment(&surl, &fs_id, "").await?;
        println!(
            "stream: quality={} total={} duration={:.2}s",
            seg.quality, seg.total, seg.duration
        );
        let ts = bot.download(&seg.url).await?;
        println!("downloaded: {} bytes", ts.len());
        let stem = strip_ext(&name);
        let out = args
            .get(3)
            .cloned()
            .unwrap_or_else(|| format!("{stem}.mp4"));
        match remux_mp4(&ts).await {
            Some(mp4) => {
                tokio::fs::write(&out, &mp4).await?;
                println!("remuxed: {} bytes -> {out}", mp4.len());
            }
            None => {
                let ts_out = format!("{stem}.ts");
                tokio::fs::write(&ts_out, &ts).await?;
                println!("ffmpeg unavailable; wrote {ts_out} ({} bytes)", ts.len());
            }
        }
        return Ok(());
    }

    let Some(token) = read_token() else {
        eprintln!("No bot token. Set TELEGRAM_BOT_TOKEN or create telegram-token.txt.");
        std::process::exit(1);
    };

    let bot = Bot::new(token);
    let username = bot.get_me().await.unwrap_or_else(|_| "bot".to_string());
    println!("TeraPlay bot @{username} is running (Option A, up to 50 MB).");

    bot.run().await
}
