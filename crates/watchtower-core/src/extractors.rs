use anyhow::{anyhow, Context, Result};
use async_trait::async_trait;
use chrono::{DateTime, TimeZone, Utc};
use regex::Regex;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::path::PathBuf;
use std::str::FromStr;
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::Mutex;
use tokio::time::timeout as tokio_timeout;

use crate::models::{Candidate, ExpandedVideo};
use crate::timeago::{parse_absolute, parse_any};

#[async_trait]
pub trait Expander: Send + Sync {
    async fn expand(&self, video_id: &str) -> Result<ExpandedVideo>;
}

pub const FALLBACK_CLIENT_VERSION: &str = "2.20241201.00.00";

pub struct RateLimiter {
    min_interval: f64,
    jitter: f64,
    lock: Mutex<Instant>,
    next_at: StdMutex<Instant>,
}

impl RateLimiter {
    pub fn new(min_interval: f64, jitter: f64) -> Self {
        let now = Instant::now();
        Self {
            min_interval,
            jitter,
            lock: Mutex::new(now),
            next_at: StdMutex::new(now),
        }
    }

    pub async fn wait(&self) {
        let _guard = self.lock.lock().await;
        let delay = {
            let next = *self.next_at.lock().unwrap();
            next.saturating_duration_since(Instant::now())
        };
        if !delay.is_zero() {
            tokio::time::sleep(delay).await;
        }
        let jitter = if self.jitter > 0.0 {
            let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.subsec_nanos()).unwrap_or(0) as f64 / 1e9;
            (nanos % 1.0) * self.jitter
        } else { 0.0 };
        *self.next_at.lock().unwrap() = Instant::now() + Duration::from_secs_f64(self.min_interval + jitter);
    }
}

pub fn make_client(timeout: f64) -> Result<reqwest::Client> {
    reqwest::Client::builder()
        .timeout(Duration::from_secs_f64(timeout.max(0.1)))
        .redirect(reqwest::redirect::Policy::limited(10))
        .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36")
        .default_headers({
            let mut h = reqwest::header::HeaderMap::new();
            h.insert(reqwest::header::ACCEPT_LANGUAGE, "en-US,en;q=0.9".parse().unwrap());
            h.insert(reqwest::header::COOKIE, "CONSENT=YES+cb; SOCS=CAI".parse().unwrap());
            h
        })
        .build()
        .context("build http client")
}

pub async fn fetch_json(
    client: &reqwest::Client,
    method: reqwest::Method,
    url: &str,
    limiter: Option<&RateLimiter>,
    body: Option<&Value>,
    extra_headers: &[(&str, String)],
) -> Result<Value> {
    if let Some(l) = limiter { l.wait().await; }
    let mut req = client.request(method, url);
    for (k, v) in extra_headers {
        req = req.header(*k, v);
    }
    if let Some(b) = body { req = req.json(b); }
    let response = req.send().await.with_context(|| format!("request {url}"))?;
    let status = response.status();
    if status.as_u16() == 429 || status.as_u16() == 403 {
        return Err(anyhow!("blocked: {} from {url}", status.as_u16()));
    }
    if status.as_u16() >= 400 {
        return Err(anyhow!("{} from {url}", status.as_u16()));
    }
    if response.url().host_str().unwrap_or("").contains("consent.") {
        return Err(anyhow!("blocked: redirected to consent wall"));
    }
    let ct = response.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or("").to_lowercase();
    if !ct.contains("json") {
        return Err(anyhow!("expected JSON, got {} from {url}", if ct.is_empty() { "unknown" } else { &ct }));
    }
    let payload: Value = response.json().await.with_context(|| format!("invalid JSON from {url}"))?;
    if !payload.is_object() {
        return Err(anyhow!("unexpected JSON root from {url}"));
    }
    Ok(payload)
}

pub fn runs_text(node: Option<&Value>) -> Option<String> {
    let node = node?;
    match node {
        Value::String(s) => if s.is_empty() { None } else { Some(s.clone()) },
        Value::Object(map) => {
            if let Some(Value::String(s)) = map.get("simpleText") {
                if !s.is_empty() { return Some(s.clone()); }
            }
            if let Some(Value::Array(runs)) = map.get("runs") {
                let joined: String = runs.iter().filter_map(|r| r.get("text").and_then(|v| v.as_str())).collect();
                if !joined.is_empty() { return Some(joined); }
            }
            if let Some(Value::String(s)) = map.get("content") {
                if !s.is_empty() { return Some(s.clone()); }
            }
            None
        }
        _ => None,
    }
}

pub fn deep_get<'a>(node: &'a Value, path: &[&str]) -> Option<&'a Value> {
    let mut cur = node;
    for key in path {
        match cur {
            Value::Object(map) => cur = map.get(*key)?,
            Value::Array(items) => {
                let idx: usize = key.parse().ok()?;
                cur = items.get(idx)?;
            }
            _ => return None,
        }
    }
    Some(cur)
}

pub fn parse_duration(value: Option<&str>) -> Option<i64> {
    let text = value?.trim();
    if text.is_empty() || !text.contains(':') { return None; }
    let mut seconds: i64 = 0;
    for part in text.split(':') {
        let n: i64 = part.trim().parse().ok()?;
        seconds = seconds * 60 + n;
    }
    Some(seconds)
}

pub fn parse_seconds(value: Option<&str>) -> Option<i64> {
    let text = value?.trim();
    if text.is_empty() { return None; }
    if text.chars().all(|c| c.is_ascii_digit()) {
        return text.parse().ok();
    }
    parse_duration(Some(text))
}

fn word_multiplier(suffix: &str) -> Option<f64> {
    match suffix.trim_end_matches('.') {
        "k" | "thousand" => Some(1_000.0),
        "m" | "mm" | "mil" | "million" => Some(1_000_000.0),
        "bn" | "b" | "billion" => Some(1_000_000_000.0),
        _ => None,
    }
}

pub fn parse_count(value: Option<&str>) -> Option<i64> {
    let value = value?;
    let text = value.replace(',', "").replace('\u{a0}', " ").replace(' ', " ").trim().to_string();
    let re_views = Regex::new(r"(?i)\bviews?\b").unwrap();
    let lowered = re_views.replace_all(&text, "").trim().to_lowercase();
    if lowered.is_empty() { return None; }
    let tokens: Vec<&str> = lowered.split_whitespace().collect();
    if tokens.is_empty() || tokens[0] == "no" || tokens[0] == "none" { return None; }
    let token_re = Regex::new(r"^([\d.,]+)([a-z]*)$").unwrap();
    for (index, token) in tokens.iter().enumerate() {
        let caps = match token_re.captures(token) { Some(c) => c, None => continue };
        let base: f64 = match caps[1].replace(',', "").parse() { Ok(v) => v, Err(_) => continue };
        let mut suffix = caps.get(2).map(|m| m.as_str()).unwrap_or("").to_string();
        if suffix.is_empty() && index + 1 < tokens.len() {
            suffix = tokens[index + 1].to_string();
        }
        let multiplier = if suffix.is_empty() { Some(1.0) } else { word_multiplier(&suffix) };
        if let Some(mult) = multiplier {
            return Some((base * mult) as i64);
        }
    }
    None
}

fn first_dict<'a>(items: &'a [Value], key: &str) -> Option<&'a Value> {
    items.iter().find_map(|item| item.get(key))
}

// --- InnerTube --------------------------------------------------------------

pub struct InnerTubeExtractor {
    pub hl: String,
    pub gl: String,
    pub limiter: RateLimiter,
    pub client: reqwest::Client,
    client_version: Mutex<Option<String>>,
}

impl InnerTubeExtractor {
    pub fn new(hl: &str, gl: &str, min_interval: f64, timeout: f64) -> Result<Self> {
        Ok(Self {
            hl: hl.to_string(),
            gl: gl.to_string(),
            limiter: RateLimiter::new(min_interval, 0.35),
            client: make_client(timeout)?,
            client_version: Mutex::new(None),
        })
    }

    pub async fn client_version(&self) -> String {
        if let Some(v) = self.client_version.lock().await.clone() { return v; }
        let re = Regex::new(r#""INNERTUBE_CLIENT_VERSION":"([\d.]+)""#).unwrap();
        self.limiter.wait().await;
        if let Ok(resp) = self.client.get("https://www.youtube.com/").send().await {
            if let Ok(text) = resp.text().await {
                if let Some(caps) = re.captures(&text) {
                    if let Some(m) = caps.get(1) {
                        let v = m.as_str().to_string();
                        *self.client_version.lock().await = Some(v.clone());
                        return v;
                    }
                }
            }
        }
        *self.client_version.lock().await = Some(FALLBACK_CLIENT_VERSION.to_string());
        FALLBACK_CLIENT_VERSION.to_string()
    }

    fn body(&self, video_id: &str, version: &str) -> Value {
        json!({
            "context": {
                "client": {
                    "hl": self.hl, "gl": self.gl, "clientName": "WEB",
                    "clientVersion": version, "originalUrl": "https://www.youtube.com/",
                    "platform": "DESKTOP", "utcOffsetMinutes": 0
                },
                "request": {"internalExperimentFlags": [], "useSsl": true},
                "user": {"lockedSafetyMode": false}
            },
            "videoId": video_id, "contentCheckOk": true, "racyCheckOk": true
        })
    }

    pub async fn expand_it(&self, video_id: &str) -> Result<ExpandedVideo> {
        let version = self.client_version().await;
        let body = self.body(video_id, &version);
        let payload = fetch_json(
            &self.client,
            reqwest::Method::POST,
            "https://www.youtube.com/youtubei/v1/next?prettyPrint=false",
            Some(&self.limiter),
            Some(&body),
            &[
                ("Content-Type", "application/json".to_string()),
                ("X-YouTube-Client-Name", "1".to_string()),
                ("X-YouTube-Client-Version", version),
                ("Origin", "https://www.youtube.com".to_string()),
                ("Referer", "https://www.youtube.com/".to_string()),
            ],
        ).await?;
        self.parse(video_id, &payload)
    }

    pub fn parse(&self, video_id: &str, payload: &Value) -> Result<ExpandedVideo> {
        let two_col = deep_get(payload, &["contents", "twoColumnWatchNextResults"])
            .ok_or_else(|| anyhow!("missing twoColumnWatchNextResults"))?;
        let empty = Vec::new();
        let items = Self::result_items(two_col).unwrap_or(empty);
        let primary = first_dict(&items, "videoPrimaryInfoRenderer");
        let secondary = first_dict(&items, "videoSecondaryInfoRenderer");

        let mut title = primary.and_then(|p| runs_text(p.get("title")));
        if title.is_none() {
            title = runs_text(deep_get(payload, &["videoDetails", "title"]));
        }
        if title.is_none() {
            title = runs_text(deep_get(payload, &[
                "playerOverlays", "playerOverlayRenderer", "videoDetails",
                "playerOverlayVideoDetailsRenderer", "title",
            ]));
        }

        let description = secondary.and_then(|s| {
            runs_text(deep_get(s, &["attributedDescription", "content"]))
                .or_else(|| runs_text(s.get("description")))
        });

        let (mut published, mut approx) = (None, false);
        if let Some(p) = primary {
            let (d, a) = parse_any(runs_text(p.get("dateText")).as_deref(), None);
            published = d;
            approx = a;
        }

        let view_count = primary.and_then(|p| {
            parse_count(runs_text(deep_get(p, &["viewCount", "videoViewCountRenderer", "viewCount"])).as_deref())
        });

        let owner = secondary.and_then(|s| deep_get(s, &["owner", "videoOwnerRenderer"]));
        let mut channel_title = runs_text(owner.and_then(|o| o.get("title")));
        let mut channel_id = owner
            .and_then(|o| deep_get(o, &["navigationEndpoint", "browseEndpoint", "browseId"]))
            .and_then(|v| v.as_str().map(|s| s.to_string()));
        if channel_title.is_none() || channel_id.is_none() {
            let overlay = deep_get(payload, &[
                "playerOverlays", "playerOverlayRenderer", "videoDetails", "playerOverlayVideoDetailsRenderer",
            ]);
            channel_title = channel_title.or_else(|| runs_text(overlay.and_then(|o| o.get("subtitle"))));
            channel_id = channel_id.or_else(|| {
                deep_get(payload, &[
                    "playerOverlays", "playerOverlayRenderer", "videoDetails",
                    "playerOverlayVideoDetailsRenderer", "subtitle", "runs", "0",
                    "navigationEndpoint", "browseEndpoint", "browseId",
                ]).and_then(|v| v.as_str().map(|s| s.to_string()))
            });
        }

        let duration = parse_seconds(runs_text(deep_get(payload, &["videoDetails", "lengthSeconds"])).as_deref());
        let related = self.parse_related(two_col)?;

        Ok(ExpandedVideo {
            video_id: video_id.to_string(),
            title: title.map(|t| t.trim().to_string()).filter(|t| !t.is_empty()).unwrap_or_else(|| video_id.to_string()),
            description,
            channel_id,
            channel_title,
            published_at: published,
            published_approx: approx,
            duration_s: duration,
            view_count,
            is_short: false,
            extracted_by: "innertube".to_string(),
            related,
            ..Default::default()
        })
    }

    fn result_items(two_col: &Value) -> Option<Vec<Value>> {
        let node = deep_get(two_col, &["results", "results"])?;
        if let Value::Array(items) = node { return Some(items.clone()); }
        if let Some(Value::Array(items)) = node.get("contents") { return Some(items.clone()); }
        None
    }

    fn parse_related(&self, two_col: &Value) -> Result<Vec<Candidate>> {
        let results = deep_get(two_col, &["secondaryResults", "secondaryResults", "results"])
            .and_then(|v| v.as_array())
            .ok_or_else(|| anyhow!("missing secondaryResults.results"))?;
        let mut out = Vec::new();
        for item in results {
            let candidate = if let Some(node) = item.get("compactVideoRenderer") {
                Self::from_compact_video(node)
            } else if let Some(node) = item.get("lockupViewModel") {
                Self::from_lockup(node)
            } else if let Some(node) = item.get("compactRadioRenderer") {
                Self::from_radio(node)
            } else { None };
            if let Some(c) = candidate { out.push(c); }
        }
        Ok(out)
    }

    fn from_compact_video(node: &Value) -> Option<Candidate> {
        let video_id = node.get("videoId")?.as_str()?.to_string();
        let title = runs_text(node.get("title"))?.trim().to_string();
        if video_id.is_empty() || title.is_empty() { return None; }
        let (published, _) = parse_any(runs_text(node.get("publishedTimeText")).as_deref(), None);
        let byline_first = deep_get(node, &["shortBylineText", "runs", "0"]);
        let channel_title = byline_first.and_then(|b| b.get("text")).and_then(|v| v.as_str()).map(|s| s.to_string());
        let channel_id = byline_first.and_then(|b| deep_get(b, &["navigationEndpoint", "browseEndpoint", "browseId"]))
            .and_then(|v| v.as_str()).map(|s| s.to_string());
        let mut is_short = false;
        if let Some(overlays) = node.get("thumbnailOverlays").and_then(|v| v.as_array()) {
            for overlay in overlays {
                if deep_get(overlay, &["thumbnailOverlayTimeStatusRenderer", "style"]).and_then(|v| v.as_str()) == Some("SHORTS") {
                    is_short = true;
                    break;
                }
            }
        }
        Some(Candidate {
            video_id,
            title,
            channel_id,
            channel_title,
            duration_s: parse_duration(runs_text(node.get("lengthText")).as_deref()),
            published_at: published,
            published_approx: true,
            view_count: parse_count(runs_text(node.get("viewCountText")).as_deref()),
            is_short,
            source: "related".to_string(),
            weight: 1.0,
        })
    }

    fn from_lockup(node: &Value) -> Option<Candidate> {
        if let Some(ct) = node.get("contentType").and_then(|v| v.as_str()) {
            if ct != "LOCKUP_CONTENT_TYPE_VIDEO" { return None; }
        }
        let video_id = node.get("contentId")?.as_str()?.to_string();
        let meta = deep_get(node, &["metadata", "lockupMetadataViewModel"])?;
        let title = runs_text(meta.get("title"))?.trim().to_string();
        if video_id.is_empty() || title.is_empty() { return None; }
        let mut channel_title = None;
        let mut channel_id = None;
        let mut published = None;
        let mut view_count = None;
        if let Some(rows) = deep_get(meta, &["metadata", "contentMetadataViewModel", "metadataRows"]).and_then(|v| v.as_array()) {
            for (row_index, row) in rows.iter().enumerate() {
                let Some(parts) = row.get("metadataParts").and_then(|v| v.as_array()) else { continue };
                if parts.is_empty() { continue; }
                if row_index == 0 {
                    channel_title = runs_text(parts[0].get("text")).or(channel_title);
                    channel_id = deep_get(&parts[0], &["text", "commandRuns", "0", "onTap", "innertubeCommand", "browseEndpoint", "browseId"])
                        .and_then(|v| v.as_str()).map(|s| s.to_string()).or(channel_id);
                }
                for part in parts {
                    let label = part.get("accessibilityLabel").and_then(|v| v.as_str()).map(|s| s.to_string())
                        .or_else(|| runs_text(part.get("text")));
                    let Some(label) = label else { continue };
                    let folded = label.to_lowercase();
                    if view_count.is_none() && folded.contains("view") {
                        view_count = parse_count(Some(&label));
                    } else if published.is_none() && folded.contains("ago") {
                        let (d, _) = parse_any(Some(&label), None);
                        published = d;
                    }
                }
            }
        }
        let mut duration = None;
        let mut is_short = false;
        let overlays = deep_get(node, &["contentImage", "thumbnailViewModel", "overlays"])
            .or_else(|| deep_get(node, &["contentImage", "overlays"]))
            .and_then(|v| v.as_array()).cloned().unwrap_or_default();
        for overlay in overlays {
            let Some(badges) = deep_get(&overlay, &["thumbnailBottomOverlayViewModel", "badges"]).and_then(|v| v.as_array()) else { continue };
            for badge in badges {
                let Some(text) = deep_get(badge, &["thumbnailBadgeViewModel", "text"]).and_then(|v| v.as_str()) else { continue };
                if text.trim().eq_ignore_ascii_case("SHORTS") { is_short = true; }
                else if duration.is_none() && text.contains(':') { duration = parse_duration(Some(text)); }
            }
        }
        Some(Candidate {
            video_id, title, channel_id, channel_title, duration_s: duration,
            published_at: published, published_approx: true, view_count, is_short,
            source: "related".to_string(), weight: 1.0,
        })
    }

    fn from_radio(node: &Value) -> Option<Candidate> {
        let playlist_id = node.get("playlistId")?.as_str()?;
        let title = runs_text(node.get("title"))?.trim().to_string();
        if playlist_id.is_empty() || title.is_empty() { return None; }
        Some(Candidate {
            video_id: format!("mix:{playlist_id}"),
            title,
            published_approx: true,
            source: "mix".to_string(),
            weight: 0.5,
            ..Default::default()
        })
    }
}

#[async_trait]
impl Expander for InnerTubeExtractor {
    async fn expand(&self, video_id: &str) -> Result<ExpandedVideo> { self.expand_it(video_id).await }
}

// --- Piped ------------------------------------------------------------------

pub struct PipedExtractor {
    pub base_url: String,
    pub limiter: RateLimiter,
    pub client: reqwest::Client,
}

impl PipedExtractor {
    pub fn new(base_url: &str, min_interval: f64, timeout: f64) -> Result<Self> {
        Ok(Self {
            base_url: base_url.trim_end_matches('/').to_string(),
            limiter: RateLimiter::new(min_interval, 0.35),
            client: make_client(timeout)?,
        })
    }

    pub fn parse(&self, video_id: &str, payload: &Value) -> Result<ExpandedVideo> {
        let title = payload.get("title").and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("piped response has no title"))?;
        let published = parse_absolute(payload.get("uploadDate").and_then(|v| v.as_str()));
        let mut related = Vec::new();
        if let Some(items) = payload.get("relatedStreams").and_then(|v| v.as_array()) {
            for item in items {
                let Some(url) = item.get("url").and_then(|v| v.as_str()) else { continue };
                let Some(child_id) = video_id_from_url(url) else { continue };
                let Some(child_title) = item.get("title").and_then(|v| v.as_str()) else { continue };
                let uploaded = item.get("uploaded").and_then(|v| v.as_i64()).filter(|v| *v > 0);
                related.push(Candidate {
                    video_id: child_id,
                    title: child_title.trim().to_string(),
                    channel_id: channel_id_from_url(item.get("uploaderUrl").and_then(|v| v.as_str())),
                    channel_title: item.get("uploaderName").and_then(|v| v.as_str()).map(|s| s.to_string()),
                    duration_s: parse_seconds(item.get("duration").map(|v| v.to_string()).as_deref()),
                    published_at: uploaded.and_then(|v| Utc.timestamp_opt(v, 0).single()),
                    published_approx: uploaded.is_none(),
                    view_count: parse_count(item.get("views").map(|v| v.to_string()).as_deref()),
                    is_short: item.get("isShort").and_then(|v| v.as_bool()).unwrap_or(false),
                    source: "related".to_string(),
                    weight: 1.0,
                });
            }
        }
        Ok(ExpandedVideo {
            video_id: video_id.to_string(),
            title: title.trim().to_string(),
            description: payload.get("description").and_then(|v| v.as_str()).map(|s| s.to_string()),
            channel_id: channel_id_from_url(payload.get("uploaderUrl").and_then(|v| v.as_str())),
            channel_title: payload.get("uploader").and_then(|v| v.as_str()).map(|s| s.to_string()),
            published_at: published,
            published_approx: published.is_none(),
            duration_s: parse_seconds(payload.get("duration").map(|v| v.to_string()).as_deref()),
            view_count: parse_count(payload.get("views").map(|v| v.to_string()).as_deref()),
            is_short: payload.get("isShort").and_then(|v| v.as_bool()).unwrap_or(false),
            extracted_by: "piped".to_string(),
            related,
            ..Default::default()
        })
    }
}

fn channel_id_from_url(url: Option<&str>) -> Option<String> {
    let url = url?;
    let marker = "/channel/";
    if let Some(rest) = url.split_once(marker).map(|(_, r)| r) {
        let id = rest.split('/').next().unwrap_or("").split('?').next().unwrap_or("");
        if !id.is_empty() { return Some(id.to_string()); }
    }
    None
}

fn video_id_from_url(url: &str) -> Option<String> {
    if let Some(rest) = url.split_once("v=").map(|(_, r)| r) {
        let id = rest.split('&').next().unwrap_or("");
        if !id.is_empty() { return Some(id.to_string()); }
    }
    None
}

#[async_trait]
impl Expander for PipedExtractor {
    async fn expand(&self, video_id: &str) -> Result<ExpandedVideo> {
        let url = format!("{}/streams/{}", self.base_url, video_id);
        let payload = fetch_json(&self.client, reqwest::Method::GET, &url, Some(&self.limiter), None, &[]).await?;
        self.parse(video_id, &payload)
    }
}

// --- RSS --------------------------------------------------------------------

pub struct RssClient {
    pub client: reqwest::Client,
}

pub fn uploads_playlist_id(channel_id: &str, include_shorts: bool) -> String {
    if let Some(rest) = channel_id.strip_prefix("UC") {
        format!("{}{}", if include_shorts { "UU" } else { "UULF" }, rest)
    } else {
        channel_id.to_string()
    }
}

impl RssClient {
    pub fn new(timeout: f64) -> Result<Self> {
        Ok(Self { client: make_client(timeout)? })
    }

    pub async fn channel_feed(&self, channel_id: &str, include_shorts: bool, since: Option<DateTime<Utc>>) -> Result<Vec<Value>> {
        let playlist = uploads_playlist_id(channel_id, include_shorts);
        let url = format!("https://www.youtube.com/feeds/videos.xml?channel_id={playlist}");
        let mut resp = self.client.get(&url).send().await?;
        if resp.status().as_u16() == 404 {
            let plain = format!("https://www.youtube.com/feeds/videos.xml?channel_id={channel_id}");
            resp = self.client.get(&plain).send().await?;
        }
        let status = resp.status();
        if status.as_u16() >= 400 {
            return Err(anyhow!("RSS {} for {channel_id}", status.as_u16()));
        }
        let text = resp.text().await?;
        parse_rss(&text, since)
    }
}

fn rss_child<'a, 'input>(
    node: roxmltree::Node<'a, 'input>,
    namespace: &str,
    local: &str,
) -> Option<roxmltree::Node<'a, 'input>> {
    node.children().find(|child| {
        child.is_element()
            && child.tag_name().name() == local
            && child.tag_name().namespace() == Some(namespace)
    })
}

pub fn parse_rss(xml_text: &str, since: Option<DateTime<Utc>>) -> Result<Vec<Value>> {
    const ATOM: &str = "http://www.w3.org/2005/Atom";
    const YT: &str = "http://www.youtube.com/xml/schemas/2015";
    const MEDIA: &str = "http://search.yahoo.com/mrss/";
    let doc = roxmltree::Document::parse(xml_text).map_err(|_| anyhow!("invalid RSS XML"))?;
    let root = doc.root_element();
    let channel_title = rss_child(root, ATOM, "title")
        .and_then(|n| n.text()).map(|s| s.trim().to_string());
    let mut out = Vec::new();
    for entry in root.children().filter(|n| {
        n.is_element()
            && n.tag_name().name() == "entry"
            && n.tag_name().namespace() == Some(ATOM)
    }) {
        let video_id = rss_child(entry, YT, "videoId").and_then(|n| n.text());
        let title = rss_child(entry, ATOM, "title").and_then(|n| n.text());
        let (Some(video_id), Some(title)) = (video_id, title) else { continue };
        let published_raw = rss_child(entry, ATOM, "published").and_then(|n| n.text());
        let published = parse_absolute(published_raw);
        if let (Some(since), Some(pub_at)) = (since, published) {
            if pub_at <= since { continue; }
        }
        let description = rss_child(entry, MEDIA, "description").and_then(|n| n.text());
        let views = rss_child(entry, MEDIA, "statistics")
            .and_then(|n| n.attribute("views")).and_then(|v| v.parse::<i64>().ok());
        let channel_id = rss_child(entry, YT, "channelId").and_then(|n| n.text());
        out.push(json!({
            "video_id": video_id,
            "title": title.trim(),
            "description": description,
            "channel_id": channel_id,
            "channel_title": channel_title,
            "published_at": published.unwrap_or_else(Utc::now).to_rfc3339(),
            "published_approx": published.is_none(),
            "view_count": views,
        }));
    }
    Ok(out)
}

// --- yt-dlp -----------------------------------------------------------------

pub fn ytdlp_available() -> bool {
    let Some(paths) = std::env::var_os("PATH") else { return false; };
    for dir in std::env::split_paths(&paths) {
        let candidate = dir.join("yt-dlp");
        if candidate.is_file() { return true; }
        #[cfg(windows)]
        {
            if dir.join("yt-dlp.exe").is_file() { return true; }
        }
    }
    false
}

fn channel_url(value: &str) -> String {
    if value.starts_with("http") { return value.to_string(); }
    if value.starts_with("UC") && value.len() == 24 && !value.contains('/') {
        return format!("https://www.youtube.com/channel/{value}/videos");
    }
    if value.starts_with('@') { return format!("https://www.youtube.com/{value}/videos"); }
    format!("https://www.youtube.com/@{value}/videos")
}

pub async fn ytdlp_channel_videos(channel: &str, limit: Option<i64>, timeout_s: u64) -> Result<Vec<Value>> {
    if !ytdlp_available() { return Err(anyhow!("yt-dlp is not installed")); }
    let mut cmd = tokio::process::Command::new("yt-dlp");
    cmd.args(["--flat-playlist", "--dump-single-json", "--no-warnings", "--ignore-errors", "--extractor-args", "youtubetab:approximate_date"]);
    if let Some(l) = limit { cmd.args(["--playlist-end", &l.to_string()]); }
    cmd.arg(channel_url(channel));
    cmd.stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped());
    let output = tokio_timeout(Duration::from_secs(timeout_s.max(1)), cmd.output()).await
        .map_err(|_| anyhow!("yt-dlp timed out"))?
        .context("spawn yt-dlp")?;
    if !output.status.success() && output.stdout.is_empty() {
        let msg = String::from_utf8_lossy(&output.stderr);
        return Err(anyhow!("yt-dlp failed: {}", msg.trim().chars().take(500).collect::<String>()));
    }
    let payload: Value = serde_json::from_slice(&output.stdout).map_err(|_| anyhow!("yt-dlp produced invalid JSON"))?;
    let entries = payload.get("entries").and_then(|v| v.as_array()).cloned().unwrap_or_default();
    let channel_id = payload.get("channel_id").or_else(|| payload.get("id")).and_then(|v| v.as_str()).map(|s| s.to_string());
    let channel_title = payload.get("channel").or_else(|| payload.get("title")).and_then(|v| v.as_str()).map(|s| s.to_string());
    let mut out = Vec::new();
    for entry in entries {
        let Some(id) = entry.get("id").and_then(|v| v.as_str()) else { continue };
        let Some(title) = entry.get("title").and_then(|v| v.as_str()) else { continue };
        if id.starts_with("UC") { continue; }
        out.push(json!({
            "video_id": id,
            "title": title.trim(),
            "description": Value::Null,
            "channel_id": entry.get("channel_id").and_then(|v| v.as_str()).map(|s| s.to_string()).or_else(|| channel_id.clone()),
            "channel_title": entry.get("channel").and_then(|v| v.as_str()).map(|s| s.to_string()).or_else(|| channel_title.clone()),
            "duration_s": entry.get("duration"),
            "view_count": entry.get("view_count"),
            "published_approx": true,
        }));
    }
    Ok(out)
}

// --- Router -----------------------------------------------------------------

#[derive(Clone, Debug, Default)]
pub struct ExtractorHealth {
    pub name: String,
    pub ok: u64,
    pub failed: u64,
    pub consecutive_failures: u64,
    pub last_error: Option<String>,
    pub degraded: bool,
}

impl ExtractorHealth {
    pub fn record_ok(&mut self) { self.ok += 1; self.consecutive_failures = 0; self.degraded = false; }
    pub fn record_failure(&mut self, error: &str, threshold: u64) {
        self.failed += 1;
        self.consecutive_failures += 1;
        self.last_error = Some(error.to_string());
        if self.consecutive_failures >= threshold { self.degraded = true; }
    }
    pub fn as_json(&self) -> Value {
        let total = self.ok + self.failed;
        json!({
            "name": self.name, "ok": self.ok, "failed": self.failed,
            "error_rate": if total > 0 { ((self.failed as f64 / total as f64) * 1000.0).round() / 1000.0 } else { 0.0 },
            "consecutive_failures": self.consecutive_failures,
            "degraded": self.degraded, "last_error": self.last_error,
        })
    }
}

pub struct ExtractorRouter {
    pub primary: InnerTubeExtractor,
    pub fallback: Option<PipedExtractor>,
    pub health: StdMutex<HashMap<String, ExtractorHealth>>,
}

impl ExtractorRouter {
    pub fn build(hl: &str, gl: &str, min_interval: f64, timeout: f64, piped_url: &str) -> Result<Self> {
        let primary = InnerTubeExtractor::new(hl, gl, min_interval, timeout)?;
        let fallback = if !piped_url.trim().is_empty() {
            Some(PipedExtractor::new(piped_url, min_interval, timeout)?)
        } else { None };
        let mut health = HashMap::new();
        health.insert("innertube".to_string(), ExtractorHealth { name: "innertube".into(), ..Default::default() });
        if fallback.is_some() {
            health.insert("piped".to_string(), ExtractorHealth { name: "piped".into(), ..Default::default() });
        }
        Ok(Self { primary, fallback, health: StdMutex::new(health) })
    }

    pub fn health_json(&self) -> Vec<Value> {
        self.health.lock().unwrap().values().cloned().map(|h| h.as_json()).collect()
    }

    pub fn record_primary_failure(&self, err: &str) {
        if let Some(h) = self.health.lock().unwrap().get_mut("innertube") { h.record_failure(err, 3); }
    }
    pub fn record_primary_ok(&self) {
        if let Some(h) = self.health.lock().unwrap().get_mut("innertube") { h.record_ok(); }
    }
    pub fn record_fallback_failure(&self, err: &str) {
        if let Some(h) = self.health.lock().unwrap().get_mut("piped") { h.record_failure(err, 3); }
    }
    pub fn record_fallback_ok(&self) {
        if let Some(h) = self.health.lock().unwrap().get_mut("piped") { h.record_ok(); }
    }
}

#[async_trait]
impl Expander for ExtractorRouter {
    async fn expand(&self, video_id: &str) -> Result<ExpandedVideo> {
        match self.primary.expand_it(video_id).await {
            Ok(v) => { self.record_primary_ok(); Ok(v) }
            Err(primary_err) => {
                self.record_primary_failure(&primary_err.to_string());
                let Some(fallback) = &self.fallback else { return Err(primary_err); };
                match fallback.expand(video_id).await {
                    Ok(v) => { self.record_fallback_ok(); Ok(v) }
                    Err(fallback_err) => {
                        self.record_fallback_failure(&fallback_err.to_string());
                        Err(fallback_err)
                    }
                }
            }
        }
    }
}

// route background date filler uses same trait object

pub type SharedExpander = Arc<dyn Expander>;

#[allow(dead_code)]
fn _unused(_: Map<String, Value>, _: PathBuf, _: fn(&str) -> Result<i64, <i64 as FromStr>::Err>) {}
