//! Cliente TikTok sin navegador ni login.
//!
//! - Página pública del video: JSON `__UNIVERSAL_DATA_FOR_REHYDRATION__` (autor, seguidores, bio,
//!   estadísticas, música, hashtags, texto en pantalla `stickersOnItem`, fotos de carruseles).
//! - `/api/comment/list/` y `/api/comment/list/reply/`: comentarios y respuestas por cursor.
//! - yt-dlp: descarga del video y lista de videos de un perfil.
//!
//! Solo usa las cookies anónimas que TikTok da a cualquier visitante en la misma sesión HTTP.
use crate::util::epoch_to_lima_iso;
use anyhow::{bail, Context, Result};
use once_cell::sync::Lazy;
use regex::Regex;
use serde::Serialize;
use serde_json::Value;
use std::collections::HashSet;
use std::time::Duration;

static VIDEO_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"/@([^/?#]+)/(video|photo)/(\d+)").unwrap());
static PROFILE_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"^/@([^/?#]+)/?$").unwrap());
static REHYDRATION_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r#"(?s)<script id="__UNIVERSAL_DATA_FOR_REHYDRATION__"[^>]*>(.*?)</script>"#).unwrap()
});

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TikTokRef {
    pub kind: String,
    pub url: String,
    pub username: String,
    pub item_id: String,
}

fn clean(raw: &str) -> String {
    let v = raw.trim().replace('\u{ff20}', "@");
    if v.contains("://") { v } else { format!("https://{v}") }
}

pub fn is_tiktok_url(value: &str) -> bool {
    url::Url::parse(&clean(value))
        .ok()
        .and_then(|u| u.host_str().map(|h| h.to_lowercase()))
        .map(|h| h == "tiktok.com" || h.ends_with(".tiktok.com"))
        .unwrap_or(false)
}

/// Clasifica un link (video, carrusel o perfil). Los links cortos se resuelven con `resolver`.
pub fn parse_tiktok_url(raw: &str, resolver: &dyn Fn(&str) -> Result<String>) -> Result<TikTokRef> {
    let value = clean(raw);
    let parsed = url::Url::parse(&value).with_context(|| format!("link inválido: {raw}"))?;
    let host = parsed.host_str().unwrap_or("").to_lowercase();
    if !(host == "tiktok.com" || host.ends_with(".tiktok.com")) {
        bail!(crate::report::CliError { kind: "ValueError", message: format!("No es un link de TikTok: {raw}") });
    }
    if host == "vm.tiktok.com" || host == "vt.tiktok.com" || parsed.path().starts_with("/t/") {
        let resolved = resolver(&value)?;
        if resolved == value {
            bail!("No se pudo resolver el link corto: {raw}");
        }
        return parse_tiktok_url(&resolved, resolver);
    }
    let path = percent_decode(parsed.path());
    if let Some(c) = VIDEO_RE.captures(&path) {
        let (user, kind, id) = (&c[1], &c[2], &c[3]);
        return Ok(TikTokRef { kind: kind.into(), url: format!("https://www.tiktok.com/@{user}/{kind}/{id}"),
                              username: user.into(), item_id: id.into() });
    }
    if let Some(c) = PROFILE_RE.captures(&path) {
        return Ok(TikTokRef { kind: "profile".into(), url: format!("https://www.tiktok.com/@{}", &c[1]),
                              username: c[1].to_string(), item_id: String::new() });
    }
    bail!(crate::report::CliError { kind: "ValueError",
        message: format!("Link de TikTok no reconocido (se espera video, foto o perfil): {raw}") })
}

fn percent_decode(s: &str) -> String {
    percent_encoding::percent_decode_str(s).decode_utf8_lossy().to_string()
}

pub fn extract_item_struct(html: &str) -> Option<Value> {
    let caps = REHYDRATION_RE.captures(html)?;
    let data: Value = serde_json::from_str(&caps[1]).ok()?;
    let item = data.pointer("/__DEFAULT_SCOPE__/webapp.video-detail/itemInfo/itemStruct")?.clone();
    item.get("id").is_some().then_some(item)
}

fn as_i64(v: &Value) -> Option<i64> {
    match v {
        Value::Number(n) => n.as_i64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

pub fn num(v: Option<&Value>) -> Option<i64> {
    v.and_then(as_i64)
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct User {
    pub uid: String,
    pub username: String,
    pub nickname: String,
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct Comment {
    pub cid: String,
    pub text: String,
    pub create_time: i64,
    pub date: String,
    pub likes: i64,
    pub reply_total: i64,
    pub user: User,
    pub reply_to_reply_id: String,
    pub liked_by_creator: bool,
    pub pinned_by_creator: bool,
    pub language: String,
    pub image: bool,
    #[serde(skip)]
    pub replies: Vec<Comment>,
}

fn s(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

pub fn normalize_comment(raw: &Value) -> Comment {
    let user = raw.get("user").cloned().unwrap_or(Value::Null);
    let reply_to = s(raw.get("reply_to_reply_id"));
    let create_time = num(raw.get("create_time")).unwrap_or(0);
    Comment {
        cid: s(raw.get("cid")),
        text: s(raw.get("text")),
        create_time,
        date: epoch_to_lima_iso(create_time),
        likes: num(raw.get("digg_count")).unwrap_or(0),
        reply_total: num(raw.get("reply_comment_total")).unwrap_or(0),
        user: User { uid: s(user.get("uid")), username: s(user.get("unique_id")), nickname: s(user.get("nickname")) },
        reply_to_reply_id: if reply_to == "0" { String::new() } else { reply_to },
        liked_by_creator: raw.get("is_author_digged").and_then(Value::as_bool).unwrap_or(false),
        pinned_by_creator: raw.get("author_pin").and_then(Value::as_bool).unwrap_or(false)
            || num(raw.get("stick_position")).unwrap_or(0) != 0,
        language: s(raw.get("comment_language")),
        image: raw.get("image_list").map(|v| !v.is_null()).unwrap_or(false),
        replies: vec![],
    }
}

pub struct CommentsResult {
    pub comments: Vec<Comment>,
    pub total_reported: Option<i64>,
    pub passes: usize,
    pub reply_errors: Vec<String>,
}

/// Abstracción del transporte JSON (permite pruebas sin red).
pub trait JsonGet: Sync {
    fn get_json(&self, url: &str) -> Result<Value>;
}

pub struct TikTokClient {
    pub http: reqwest::blocking::Client,
    pub delay: Duration,
}

impl TikTokClient {
    pub fn new() -> Result<Self> {
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert("Referer", "https://www.tiktok.com/".parse()?);
        headers.insert("Accept-Language", "es-PE,es;q=0.9,en;q=0.8".parse()?);
        let http = reqwest::blocking::Client::builder()
            .user_agent(crate::net::BROWSER_UA)
            .default_headers(headers)
            .cookie_store(true)
            .timeout(Duration::from_secs(30))
            .build()?;
        Ok(Self { http, delay: Duration::from_millis(350) })
    }

    pub fn get_text(&self, url: &str) -> Result<String> {
        let mut last = None;
        for attempt in 0..3u64 {
            match self.http.get(url).send().and_then(|r| r.error_for_status()).and_then(|r| r.text()) {
                Ok(t) => return Ok(t),
                Err(e) => {
                    last = Some(e);
                    std::thread::sleep(Duration::from_millis(1000 + attempt * 1500));
                }
            }
        }
        bail!("Fallo de red con TikTok: {}", last.map(|e| e.to_string()).unwrap_or_default())
    }

    pub fn fetch_item(&self, url: &str) -> Result<Option<Value>> {
        Ok(extract_item_struct(&self.get_text(url)?))
    }

    pub fn resolve(&self, url: &str) -> Result<String> {
        Ok(self.http.get(url).send()?.url().to_string())
    }

    pub fn get_bytes(&self, url: &str) -> Result<Vec<u8>> {
        Ok(self.http.get(url).send()?.error_for_status()?.bytes()?.to_vec())
    }
}

impl JsonGet for TikTokClient {
    fn get_json(&self, url: &str) -> Result<Value> {
        let mut text = String::new();
        for attempt in 0..3u64 {
            text = self.get_text(url)?;
            if let Ok(v) = serde_json::from_str::<Value>(&text) {
                return Ok(v);
            }
            std::thread::sleep(Duration::from_millis(1000 + attempt * 1500));
        }
        bail!("TikTok devolvió una respuesta vacía o no JSON ({} bytes)", text.len())
    }
}

/// Todos los comentarios de primer nivel (varias pasadas unidas: la API repite o
/// recorta páginas) y sus respuestas en paralelo.
pub fn fetch_comments(api: &dyn JsonGet, item_id: &str, max_comments: usize, with_replies: bool,
                      delay: Duration, progress: &dyn Fn(&str)) -> Result<CommentsResult> {
    let mut comments: Vec<Comment> = Vec::new();
    let mut seen = HashSet::new();
    let mut total: Option<i64> = None;
    let mut passes = 0;
    for count in [50, 20, 30] {
        passes += 1;
        let before = comments.len();
        let mut cursor: i64 = 0;
        for _page in 0..400 {
            let data = api.get_json(&format!(
                "https://www.tiktok.com/api/comment/list/?aid=1988&count={count}&aweme_id={item_id}&cursor={cursor}"))?;
            if total.is_none() {
                total = num(data.get("total"));
            }
            for raw in data.get("comments").and_then(Value::as_array).into_iter().flatten() {
                let c = normalize_comment(raw);
                if !c.cid.is_empty() && seen.insert(c.cid.clone()) {
                    comments.push(c);
                }
            }
            progress(&format!("comentarios: {} de primer nivel (TikTok reporta {})", comments.len(),
                              total.map(|t| t.to_string()).unwrap_or("?".into())));
            let has_more = num(data.get("has_more")).unwrap_or(0) != 0 || data.get("has_more") == Some(&Value::Bool(true));
            if !has_more || (max_comments > 0 && comments.len() >= max_comments) {
                break;
            }
            match num(data.get("cursor")) {
                Some(next) if next != cursor => cursor = next,
                _ => break,
            }
            std::thread::sleep(delay);
        }
        let covered = comments.len() as i64 + comments.iter().map(|c| c.reply_total).sum::<i64>();
        if (max_comments > 0 && comments.len() >= max_comments) || total.unwrap_or(0) == 0
            || covered >= total.unwrap_or(0) || (passes > 1 && comments.len() == before)
        {
            break;
        }
    }
    if max_comments > 0 {
        comments.truncate(max_comments);
    }
    let mut reply_errors = Vec::new();
    if with_replies {
        use rayon::prelude::*;
        let pool = rayon::ThreadPoolBuilder::new().num_threads(4).build()?;
        let results: Vec<(usize, Result<Vec<Comment>>)> = pool.install(|| {
            comments.par_iter().enumerate().filter(|(_, c)| c.reply_total > 0)
                .map(|(i, c)| (i, fetch_replies(api, item_id, &c.cid, delay)))
                .collect()
        });
        for (i, result) in results {
            match result {
                Ok(replies) => comments[i].replies = replies,
                Err(e) => reply_errors.push(format!("{}: {e:#}", comments[i].cid)),
            }
        }
    }
    Ok(CommentsResult { comments, total_reported: total, passes, reply_errors })
}

pub fn fetch_replies(api: &dyn JsonGet, item_id: &str, comment_id: &str, delay: Duration) -> Result<Vec<Comment>> {
    let mut replies = Vec::new();
    let mut seen = HashSet::new();
    let mut cursor: i64 = 0;
    for _ in 0..200 {
        let data = api.get_json(&format!(
            "https://www.tiktok.com/api/comment/list/reply/?aid=1988&count=50&item_id={item_id}&comment_id={comment_id}&cursor={cursor}"))?;
        for raw in data.get("comments").and_then(Value::as_array).into_iter().flatten() {
            let c = normalize_comment(raw);
            if !c.cid.is_empty() && seen.insert(c.cid.clone()) {
                replies.push(c);
            }
        }
        let has_more = num(data.get("has_more")).unwrap_or(0) != 0;
        match num(data.get("cursor")) {
            Some(next) if has_more && next != cursor => cursor = next,
            _ => break,
        }
        std::thread::sleep(delay);
    }
    Ok(replies)
}

#[derive(Debug, Clone, Serialize)]
pub struct ProfileVideo {
    pub id: String,
    pub url: String,
    pub views: Option<i64>,
    pub likes: Option<i64>,
    pub comments: Option<i64>,
    pub date: String,
    pub description: String,
}

pub fn list_profile_videos(username: &str, scan: usize, quiet: bool) -> Result<Vec<ProfileVideo>> {
    let mut opts = crate::ytdlp::YtOptions { youtube: false, quiet, ..Default::default() };
    opts.retries = 3;
    let mut cmd = crate::ytdlp::base_command(&opts)?;
    cmd.args(["--skip-download", "-J", "--flat-playlist", "--playlist-end"]).arg(scan.max(1).to_string());
    cmd.arg(format!("https://www.tiktok.com/@{username}"));
    let output = cmd.output()?;
    let info: Value = serde_json::from_slice(&output.stdout)
        .with_context(|| format!("yt-dlp no pudo listar @{username}: {}", String::from_utf8_lossy(&output.stderr).trim()))?;
    Ok(info.get("entries").and_then(Value::as_array).into_iter().flatten().filter_map(|e| {
        let id = s(e.get("id"));
        (!id.is_empty()).then(|| ProfileVideo {
            url: e.get("url").and_then(Value::as_str).map(str::to_string)
                .unwrap_or_else(|| format!("https://www.tiktok.com/@{username}/video/{id}")),
            id,
            views: num(e.get("view_count")),
            likes: num(e.get("like_count")),
            comments: num(e.get("comment_count")),
            date: epoch_to_lima_iso(num(e.get("timestamp")).unwrap_or(0)),
            description: s(e.get("description")),
        })
    }).collect())
}

pub fn pick_top_videos(videos: &[ProfileVideo], top: usize) -> Vec<ProfileVideo> {
    let mut ranked = videos.to_vec();
    ranked.sort_by_key(|v| std::cmp::Reverse(v.views.unwrap_or(0)));
    ranked.truncate(top.max(1));
    ranked
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::collections::HashMap;

    fn no_resolve(_: &str) -> Result<String> {
        bail!("sin red")
    }

    #[test]
    fn parses_links() {
        let r = parse_tiktok_url("https://www.tiktok.com/\u{ff20}daenerysimportaciones/video/7717849861403446548?lang=es", &no_resolve).unwrap();
        assert_eq!((r.kind.as_str(), r.username.as_str(), r.item_id.as_str()), ("video", "daenerysimportaciones", "7717849861403446548"));
        assert_eq!(r.url, "https://www.tiktok.com/@daenerysimportaciones/video/7717849861403446548");
        assert_eq!(parse_tiktok_url("tiktok.com/@a.b/photo/123", &no_resolve).unwrap().kind, "photo");
        assert_eq!(parse_tiktok_url("https://www.tiktok.com/@yeswinsac", &no_resolve).unwrap().kind, "profile");
        let short = parse_tiktok_url("https://vm.tiktok.com/ZMabc/", &|_| Ok("https://www.tiktok.com/@x/video/99?_r=1".into())).unwrap();
        assert_eq!(short.item_id, "99");
        assert!(parse_tiktok_url("https://www.youtube.com/watch?v=abc", &no_resolve).is_err());
        assert!(is_tiktok_url("https://m.tiktok.com/@a/video/1"));
        assert!(!is_tiktok_url("https://www.youtube.com/@a"));
    }

    #[test]
    fn extracts_item() {
        let payload = json!({"__DEFAULT_SCOPE__": {"webapp.video-detail": {"itemInfo": {"itemStruct": {"id": "5", "desc": "hola"}}}}});
        let html = format!(r#"<script id="__UNIVERSAL_DATA_FOR_REHYDRATION__" type="application/json">{payload}</script>"#);
        assert_eq!(extract_item_struct(&html).unwrap()["desc"], "hola");
        assert!(extract_item_struct("<html>captcha</html>").is_none());
    }

    struct Fake(HashMap<(i64, i64), Value>, Value);
    impl JsonGet for Fake {
        fn get_json(&self, url: &str) -> Result<Value> {
            if url.contains("/reply/") {
                return Ok(json!({"comments": [self.1.clone()], "has_more": 0, "cursor": 0}));
            }
            let count: i64 = url.split("count=").nth(1).unwrap().split('&').next().unwrap().parse().unwrap();
            let cursor: i64 = url.split("cursor=").nth(1).unwrap().parse().unwrap();
            Ok(self.0[&(count, cursor)].clone())
        }
    }

    fn raw(cid: &str, text: &str, replies: i64) -> Value {
        json!({"cid": cid, "text": text, "create_time": 100, "digg_count": 0, "reply_comment_total": replies,
               "reply_to_reply_id": "0", "user": {"uid": "u1", "unique_id": "cliente"}})
    }

    #[test]
    fn merges_passes_and_fetches_replies() {
        let (a, b, c) = (raw("1", "precio?", 1), raw("2", "x", 0), raw("3", "y", 0));
        let mut pages = HashMap::new();
        pages.insert((50, 0), json!({"total": 4, "comments": [a, b], "has_more": 1, "cursor": 50}));
        pages.insert((50, 50), json!({"comments": [b], "has_more": 0, "cursor": 100}));
        pages.insert((20, 0), json!({"comments": [a, c], "has_more": 0, "cursor": 20}));
        pages.insert((30, 0), json!({"comments": [a], "has_more": 0, "cursor": 30}));
        let reply = json!({"cid": "9", "text": "S/25 la caja", "create_time": 200, "user": {"uid": "c", "unique_id": "tienda"}});
        let result = fetch_comments(&Fake(pages, reply), "77", 0, true, Duration::ZERO, &|_| {}).unwrap();
        let mut ids: Vec<_> = result.comments.iter().map(|c| c.cid.clone()).collect();
        ids.sort();
        assert_eq!(ids, vec!["1", "2", "3"]);
        assert_eq!(result.comments[0].replies[0].text, "S/25 la caja");
    }
}
