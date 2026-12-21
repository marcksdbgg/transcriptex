//! Cliente TikTok: links, página pública del video, comentarios y perfil.
pub fn is_tiktok_url(value: &str) -> bool {
    let value = value.trim().replace('\u{ff20}', "@");
    let value = if value.contains("://") { value } else { format!("https://{value}") };
    url::Url::parse(&value)
        .ok()
        .and_then(|u| u.host_str().map(|h| h.to_lowercase()))
        .map(|h| h == "tiktok.com" || h.ends_with(".tiktok.com"))
        .unwrap_or(false)
}
