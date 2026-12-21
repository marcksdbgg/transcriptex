//! Árbol de comentarios, clasificación, resumen, metadatos y Markdown.
use super::client::{num, Comment, TikTokRef};
use crate::util::{collapse_ws, epoch_to_lima_iso, fold, mmss};
use once_cell::sync::Lazy;
use regex::Regex;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap, HashSet};

const PROVINCES: &str = "arequipa|cusco|cuzco|trujillo|piura|chiclayo|puno|juliaca|ica|huancayo|tacna|tumbes|cajamarca|ayacucho|huanuco|pucallpa|iquitos|tarapoto|moquegua|chimbote|huaraz|abancay|andahuaylas|puerto maldonado|chincha|pisco|huacho|barranca|jaen|sullana|talara|moyobamba|cerro de pasco|huancavelica|amazonas|loreto|ucayali|san martin|lambayeque|la libertad|ancash|apurimac|madre de dios|pasco|junin|selva|sierra|norte|sur";

pub const CATEGORIES: &[(&str, &str)] = &[
    ("precio", "Preguntan precio"),
    ("catalogo", "Piden catálogo o más modelos"),
    ("unidad_o_minimo", "Venta por unidad / mínimo / por mayor"),
    ("envio_provincia", "Envío a provincia / delivery"),
    ("direccion", "Dirección o ubicación"),
    ("contacto_whatsapp", "Contacto, número o WhatsApp"),
    ("interes_compra", "Intención de compra"),
];

static PATTERNS: Lazy<Vec<(&'static str, Regex)>> = Lazy::new(|| {
    let p = |s: &str| Regex::new(s).unwrap();
    vec![
        ("precio", p(r"\bprecio|\bpreci|\bcuanto|\bcuesta|\bcosto|\bvale\b|\bvalen\b|\ba como\b|\bs/|\bsoles\b|\bprice")),
        ("catalogo", p(r"catalog|\blista\b|\bmodelos\b|\bque mas (tienen|hay|venden)|\bmas fotos\b|\bvariedad|\bstock\b|\bcolores\b")),
        ("unidad_o_minimo", p(r"unidad|\bx ?1\b|\bsolo (1|uno|una)\b|\buna sola\b|\bun solo\b|minimo|por mayor|por menor|\bmenor\b|docena|\bcaja|cajon|\bcuant[oa]s? (piezas|unidades|vienen|trae)|\bpiezas\b|\bsuelt[oa]s?\b|\bmayorista")),
        ("envio_provincia", p(&format!(r"\benvi|\bmandan|\bmandas|\bmanda[ns]?\b|provincia|delivery|shalom|olva|marvisur|agencia|\bllega|departament|\ba nivel nacional|\btodo el peru|\b({PROVINCES})\b"))),
        ("direccion", p(r"direcc|ubicac|ubicad|\bdonde\b|\bdnd\b|\btienda\b|\blocal\b|galeria|\bstand\b|\bqueda\b|\bmapa\b|\bjiron\b|\bjr\b|\bavenida\b|\bgamarra\b|\bmesa redonda\b|\bcentro de lima\b")),
        ("contacto_whatsapp", p(r"whats|\bwsp|\bwasap|\bwasa|\bwhasap|\bwa\b|\bnumero\b|\bnum\b|\bnro\b|\bcel\b|celular|contacto|\binfo\b|informacion|\binbox\b|\bdm\b|privado|\bescrib|\bmensaje|\b9\d{8}\b")),
        ("interes_compra", p(r"\bquiero\b|\bme interesa|\binteresad|\bpedido|\bcomprar|\bcompro\b|\bsepar|\bencarg|\bnecesito\b|\bme llevo\b")),
    ]
});

pub fn classify_comment(text: &str) -> Vec<String> {
    let normalized = collapse_ws(&fold(text));
    PATTERNS.iter().filter(|(_, re)| re.is_match(&normalized)).map(|(n, _)| n.to_string()).collect()
}

pub fn is_question(text: &str, categories: &[String]) -> bool {
    text.contains('?') || text.contains('¿') || categories.iter().any(|c| c != "interes_compra")
}

fn comment_json(c: &Comment) -> Map<String, Value> {
    match serde_json::to_value(c).unwrap() {
        Value::Object(m) => m,
        _ => unreachable!(),
    }
}

/// Árbol cronológico: marca al creador y a quién responde cada respuesta.
pub fn build_comment_tree(raw: &[Comment], creator_uid: &str, creator_username: &str) -> Vec<Value> {
    let is_creator = |c: &Comment| {
        (!creator_uid.is_empty() && c.user.uid == creator_uid)
            || (!creator_username.is_empty() && c.user.username.eq_ignore_ascii_case(creator_username))
    };
    let mut sorted: Vec<&Comment> = raw.iter().collect();
    sorted.sort_by(|a, b| (a.create_time, &a.cid).cmp(&(b.create_time, &b.cid)));
    let mut tree = Vec::new();
    for (order, c) in sorted.into_iter().enumerate() {
        let mut replies: Vec<&Comment> = c.replies.iter().collect();
        replies.sort_by(|a, b| (a.create_time, &a.cid).cmp(&(b.create_time, &b.cid)));
        let by_id: HashMap<&str, &Comment> = replies.iter().map(|r| (r.cid.as_str(), *r)).collect();
        let nodes: Vec<Value> = replies.iter().map(|r| {
            let target = by_id.get(r.reply_to_reply_id.as_str()).copied().unwrap_or(c);
            let mut m = comment_json(r);
            m.remove("reply_total");
            m.insert("by_creator".into(), json!(is_creator(r)));
            m.insert("reply_to".into(), json!(target.user.username));
            m.insert("categories".into(), json!(classify_comment(&r.text)));
            Value::Object(m)
        }).collect();
        let categories = classify_comment(&c.text);
        let creator_replied = nodes.iter().any(|n| n["by_creator"] == true);
        let mut m = comment_json(c);
        m.insert("by_creator".into(), json!(is_creator(c)));
        m.insert("is_question".into(), json!(is_question(&c.text, &categories)));
        m.insert("categories".into(), json!(categories));
        m.insert("creator_replied".into(), json!(creator_replied));
        m.insert("replies_fetched".into(), json!(nodes.len()));
        m.insert("replies".into(), Value::Array(nodes));
        m.insert("order".into(), json!(order + 1));
        tree.push(Value::Object(m));
    }
    tree
}

fn s<'a>(v: &'a Value, k: &str) -> &'a str {
    v.get(k).and_then(Value::as_str).unwrap_or("")
}
fn b(v: &Value, k: &str) -> bool {
    v.get(k).and_then(Value::as_bool).unwrap_or(false)
}
fn i(v: &Value, k: &str) -> i64 {
    v.get(k).and_then(Value::as_i64).unwrap_or(0)
}

pub fn summarize_comments(tree: &[Value], total_reported: Option<i64>) -> Value {
    let all_replies: Vec<&Value> = tree.iter().flat_map(|c| c["replies"].as_array().unwrap().iter()).collect();
    let customers: Vec<&Value> = tree.iter().filter(|c| !b(c, "by_creator")).collect();
    let customer_msgs: Vec<&Value> = customers.iter().copied().chain(all_replies.iter().copied().filter(|r| !b(r, "by_creator"))).collect();
    let count_cats = |msgs: &[&Value]| -> Value {
        let mut m = Map::new();
        for (name, _) in CATEGORIES {
            let n = msgs.iter().filter(|x| x["categories"].as_array().unwrap().iter().any(|c| c == name)).count();
            m.insert(name.to_string(), json!(n));
        }
        Value::Object(m)
    };
    let questions: Vec<&Value> = customers.iter().copied().filter(|c| b(c, "is_question")).collect();
    let mut unanswered: Vec<&Value> = questions.iter().copied().filter(|c| !b(c, "creator_replied")).collect();
    let mut creator_msgs: Vec<&Value> = tree.iter().filter(|c| b(c, "by_creator")).chain(all_replies.iter().copied().filter(|r| b(r, "by_creator"))).collect();
    creator_msgs.sort_by_key(|m| i(m, "create_time"));
    let mut per_day = BTreeMap::new();
    for m in tree.iter().chain(all_replies.iter().copied()) {
        let d = s(m, "date");
        if d.len() >= 10 {
            *per_day.entry(d[..10].to_string()).or_insert(0) += 1;
        }
    }
    let users: HashSet<String> = customer_msgs.iter().map(|m| {
        let u = &m["user"];
        let uid = s(u, "uid");
        if uid.is_empty() { s(u, "username").to_string() } else { uid.to_string() }
    }).filter(|u| !u.is_empty()).collect();
    let replies_fetched: i64 = tree.iter().map(|c| i(c, "replies_fetched")).sum();
    let replies_reported: i64 = tree.iter().map(|c| i(c, "reply_total")).sum();
    let brief = |c: &&Value| json!({"cid": s(c, "cid"), "user": s(&c["user"], "username"), "date": s(c, "date"),
                                   "likes": i(c, "likes"), "text": s(c, "text"), "categories": c["categories"]});
    let mut top = customers.clone();
    top.sort_by_key(|c| std::cmp::Reverse(i(c, "likes")));
    unanswered.sort_by_key(|c| std::cmp::Reverse(i(c, "likes")));
    json!({
        "total_reported_by_tiktok": total_reported,
        "top_level": tree.len(),
        "replies_fetched": replies_fetched,
        "replies_reported": replies_reported,
        "total_fetched": tree.len() as i64 + replies_fetched,
        "unique_commenters": users.len(),
        "creator_messages": creator_msgs.len(),
        "categories_all_messages": count_cats(&customer_msgs),
        "categories_top_level": count_cats(&customers),
        "questions_top_level": questions.len(),
        "questions_answered_by_creator": questions.len() - unanswered.len(),
        "questions_unanswered_by_creator": unanswered.len(),
        "top_level_without_creator_reply": customers.iter().filter(|c| !b(c, "creator_replied")).count(),
        "liked_by_creator": customer_msgs.iter().filter(|m| b(m, "liked_by_creator")).count(),
        "first_comment": tree.first().map(|c| s(c, "date")).unwrap_or(""),
        "last_comment": tree.iter().map(|c| s(c, "date")).max().unwrap_or(""),
        "per_day": per_day,
        "top_liked": top.iter().take(10).map(brief).collect::<Vec<_>>(),
        "unanswered_questions": unanswered.iter().take(25).map(brief).collect::<Vec<_>>(),
        "creator_answers": creator_msgs.iter().take(40).map(|m| json!({"date": s(m, "date"), "text": s(m, "text"), "reply_to": s(m, "reply_to")})).collect::<Vec<_>>(),
    })
}

// ---------------------------------------------------------------------------
// Metadatos
// ---------------------------------------------------------------------------

static URL_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"(?i)(?:https?://|www\.)\S+|\b[\w.-]+\.(?:com|pe|net|org|link|me|bio|shop|store)(?:/\S*)?").unwrap());
static EMAIL_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"[\w.+-]+@[\w-]+\.[\w.]+").unwrap());
static HASHTAG_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"#([\w\u{00C0}-\u{024F}]+)").unwrap());
static WA_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"whats|\bwsp|\bwa\b|wasap").unwrap());

fn dedup(items: Vec<String>) -> Vec<String> {
    let mut seen = HashSet::new();
    items.into_iter().filter(|x| seen.insert(x.clone())).collect()
}

pub fn detect_contacts(text: &str) -> Value {
    let emails = dedup(EMAIL_RE.find_iter(text).map(|m| m.as_str().to_string()).collect());
    let urls = dedup(URL_RE.find_iter(text).map(|m| m.as_str().to_string()).filter(|u| !emails.iter().any(|e| e.contains(u.as_str()))).collect());
    let phones = dedup(super::keyframes::PHONE_RE.find_iter(text).map(|m| m.as_str().replace([' ', '-'], "")).collect());
    json!({"urls": urls, "emails": emails, "phones": phones, "whatsapp_mentioned": WA_RE.is_match(&fold(text))})
}

fn first_str<'a>(vals: &[&'a str]) -> &'a str {
    vals.iter().copied().find(|x| !x.is_empty()).unwrap_or("")
}

fn first_num(vals: &[Option<&Value>]) -> Value {
    vals.iter().find_map(|v| num(*v)).map(Value::from).unwrap_or(Value::Null)
}

pub fn build_metadata(r: &TikTokRef, item: Option<&Value>, info: &Value) -> Value {
    let null = Value::Null;
    let item = item.unwrap_or(&null);
    let author = item.get("author").unwrap_or(&null);
    let astats = item.get("authorStatsV2").or(item.get("authorStats")).unwrap_or(&null);
    let stats = item.get("statsV2").or(item.get("stats")).unwrap_or(&null);
    let music = item.get("music").unwrap_or(&null);
    let video = item.get("video").unwrap_or(&null);
    let description = if item.is_null() { s(info, "description") } else { s(item, "desc") }.to_string();
    let mut hashtags: Vec<String> = item.get("textExtra").and_then(Value::as_array).into_iter().flatten()
        .filter_map(|x| x.get("hashtagName").and_then(Value::as_str)).map(str::to_string).collect();
    hashtags.extend(item.get("challenges").and_then(Value::as_array).into_iter().flatten()
        .filter_map(|x| x.get("title").and_then(Value::as_str)).map(str::to_string));
    hashtags.extend(HASHTAG_RE.captures_iter(&description).map(|c| c[1].to_string()));
    let hashtags = dedup(hashtags.into_iter().map(|h| h.trim().to_string()).filter(|h| !h.is_empty()).collect());
    let bio = s(author, "signature").to_string();
    let created = num(item.get("createTime")).or(num(info.get("timestamp")));
    let images = item.pointer("/imagePost/images").and_then(Value::as_array).map(|a| a.len()).unwrap_or(0);
    let stickers: Vec<String> = item.get("stickersOnItem").and_then(Value::as_array).into_iter().flatten()
        .flat_map(|st| st.get("stickerText").and_then(Value::as_array).into_iter().flatten())
        .filter_map(Value::as_str).map(|t| t.trim().to_string()).filter(|t| !t.is_empty()).collect();
    let username = first_str(&[s(author, "uniqueId"), s(info, "uploader"), r.username.as_str()]).to_string();
    let id = first_str(&[s(item, "id"), s(info, "id"), r.item_id.as_str()]).to_string();
    let kind = if images > 0 || r.kind == "photo" { "carrusel" } else { "video" };
    let artists = info.get("artists").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", ")).unwrap_or_default();
    json!({
        "id": id,
        "url": format!("https://www.tiktok.com/@{username}/{}/{id}", if kind == "carrusel" { "photo" } else { "video" }),
        "type": kind,
        "description": description,
        "hashtags": hashtags,
        "created": created.map(epoch_to_lima_iso).unwrap_or_default(),
        "created_epoch": created,
        "duration_s": first_num(&[video.get("duration"), info.get("duration")]),
        "image_count": if images > 0 { json!(images) } else { Value::Null },
        "location_created": s(item, "locationCreated"),
        "text_language": s(item, "textLanguage"),
        "stats": {
            "views": first_num(&[stats.get("playCount"), info.get("view_count")]),
            "likes": first_num(&[stats.get("diggCount"), info.get("like_count")]),
            "comments": first_num(&[stats.get("commentCount"), info.get("comment_count")]),
            "shares": first_num(&[stats.get("shareCount"), info.get("repost_count")]),
            "saves": first_num(&[stats.get("collectCount"), info.get("save_count")]),
            "reposts": first_num(&[stats.get("repostCount")]),
        },
        "author": {
            "username": username,
            "nickname": first_str(&[s(author, "nickname"), s(info, "channel")]),
            "id": first_str(&[s(author, "id"), s(info, "uploader_id")]),
            "sec_uid": first_str(&[s(author, "secUid"), s(info, "channel_id")]),
            "profile_url": format!("https://www.tiktok.com/@{username}"),
            "verified": author.get("verified"),
            "private": author.get("privateAccount"),
            "tiktok_seller": author.get("ttSeller"),
            "followers": first_num(&[astats.get("followerCount")]),
            "following": first_num(&[astats.get("followingCount")]),
            "total_likes": first_num(&[astats.get("heartCount"), astats.get("heart")]),
            "videos": first_num(&[astats.get("videoCount")]),
            "bio": bio,
            "bio_link": author.pointer("/bioLink/link"),
            "bio_contacts": detect_contacts(&bio),
            "account_created": epoch_to_lima_iso(num(author.get("createTime")).unwrap_or(0)),
        },
        "music": {
            "id": s(music, "id"),
            "title": first_str(&[s(music, "title"), s(info, "track")]),
            "author": if s(music, "authorName").is_empty() { artists } else { s(music, "authorName").to_string() },
            "original": music.get("original"),
            "album": s(music, "album"),
            "duration_s": first_num(&[music.get("duration")]),
        },
        "on_screen_text_tiktok": stickers,
        "description_contacts": detect_contacts(&description),
        "is_ad": item.get("isAd"),
        "ai_generated_label": item.get("IsAigc").or(item.get("aigcLabelType")),
        "comments_enabled": if item.is_null() { Value::Null } else { json!(num(item.get("itemCommentStatus")).unwrap_or(0) == 0) },
        "sources": {"page_json": !item.is_null(), "yt_dlp": info.as_object().map(|o| !o.is_empty()).unwrap_or(false)},
    })
}

// ---------------------------------------------------------------------------
// Markdown
// ---------------------------------------------------------------------------

fn fmt_int(v: &Value) -> String {
    match v.as_i64() {
        Some(n) => {
            let digits = n.abs().to_string();
            let mut out = String::new();
            for (k, ch) in digits.chars().enumerate() {
                if k > 0 && (digits.len() - k) % 3 == 0 {
                    out.push(' ');
                }
                out.push(ch);
            }
            if n < 0 { format!("-{out}") } else { out }
        }
        None => "—".into(),
    }
}

fn q(text: &str) -> String {
    collapse_ws(text)
}

fn short_date(v: &str) -> String {
    v.chars().take(16).collect::<String>().replace('T', " ")
}

pub fn render_comments_md(meta: &Value, tree: &[Value]) -> String {
    let mut lines = vec![
        format!("# Comentarios de @{} · {}", s(&meta["author"], "username"), s(meta, "id")), String::new(),
        format!("Orden cronológico (hora de Lima). ★ = creador, ♥ = le dio like el creador, 📌 = fijado. Total de primer nivel: {}.", tree.len()),
        String::new(),
    ];
    for n in tree {
        let flags = format!("{}{}{}", if b(n, "by_creator") { "★ " } else { "" }, if b(n, "liked_by_creator") { "♥ " } else { "" },
                            if b(n, "pinned_by_creator") { "📌 " } else { "" });
        let cats: Vec<&str> = n["categories"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
        let cats = if cats.is_empty() { String::new() } else { format!(" `{}`", cats.join(", ")) };
        let status = if b(n, "is_question") && !b(n, "by_creator") {
            if b(n, "creator_replied") { " — ✅ respondió el creador" } else { " — ⚠️ sin respuesta del creador" }
        } else { "" };
        lines.push(format!("{}. {flags}**@{}** · {} · {} likes · {} resp.{cats}{status}  ", i(n, "order"), s(&n["user"], "username"),
                           short_date(s(n, "date")), i(n, "likes"), i(n, "reply_total")));
        lines.push(format!("   {}", q(s(n, "text"))));
        for r in n["replies"].as_array().unwrap() {
            lines.push(format!("   - {}**@{}** → @{} · {} · {} likes: {}", if b(r, "by_creator") { "★ " } else { "" },
                               s(&r["user"], "username"), s(r, "reply_to"), short_date(s(r, "date")), i(r, "likes"), q(s(r, "text"))));
        }
        if i(n, "reply_total") > i(n, "replies_fetched") {
            lines.push(format!("   - _(TikTok reporta {} respuestas; se obtuvieron {})_", i(n, "reply_total"), i(n, "replies_fetched")));
        }
    }
    lines.join("\n") + "\n"
}

pub fn render_summary_md(report: &Value) -> String {
    let m = &report["metadata"];
    let a = &m["author"];
    let st = &m["stats"];
    let mut out = vec![
        format!("# TikTok @{} · {}", s(a, "username"), s(m, "id")), String::new(),
        format!("<{}>  ", s(m, "url")),
        format!("Tipo: **{}** · Publicado: **{}** (Lima){}{}", s(m, "type"),
                if s(m, "created").is_empty() { "—".into() } else { short_date(s(m, "created")) },
                m["duration_s"].as_i64().map(|d| format!(" · Duración: **{d} s**")).unwrap_or_default(),
                m["image_count"].as_i64().map(|d| format!(" · Fotos: **{d}**")).unwrap_or_default()),
        String::new(), "## Números".into(), String::new(),
        "| Vistas | Likes | Comentarios | Compartidos | Guardados |".into(), "|---|---|---|---|---|".into(),
        format!("| {} | {} | {} | {} | {} |", fmt_int(&st["views"]), fmt_int(&st["likes"]), fmt_int(&st["comments"]),
                fmt_int(&st["shares"]), fmt_int(&st["saves"])),
        String::new(), "## Autor".into(), String::new(),
        format!("- **{}** (@{}) · {} seguidores · {} likes · {} videos", s(a, "nickname"), s(a, "username"),
                fmt_int(&a["followers"]), fmt_int(&a["total_likes"]), fmt_int(&a["videos"])),
        format!("- Bio: {}", if s(a, "bio").is_empty() { "—".into() } else { q(s(a, "bio")) }),
    ];
    if let Some(link) = a["bio_link"].as_str() {
        out.push(format!("- Enlace de la bio: {link}"));
    }
    let c = &a["bio_contacts"];
    let contacts: Vec<String> = ["phones", "urls", "emails"].iter().flat_map(|k| c[*k].as_array().cloned().unwrap_or_default())
        .filter_map(|v| v.as_str().map(str::to_string)).collect();
    if !contacts.is_empty() {
        out.push(format!("- Contactos en la bio: {}", contacts.join(", ")));
    }
    out.extend([String::new(), "## Descripción".into(), String::new(),
                if s(m, "description").is_empty() { "—".into() } else { q(s(m, "description")) }, String::new()]);
    let tags: Vec<String> = m["hashtags"].as_array().unwrap().iter().filter_map(Value::as_str).map(|h| format!("#{h}")).collect();
    if !tags.is_empty() {
        out.extend([format!("Hashtags: {}", tags.join(" ")), String::new()]);
    }
    if !s(&m["music"], "title").is_empty() {
        let author = s(&m["music"], "author");
        out.extend([format!("Música: {}{}", s(&m["music"], "title"), if author.is_empty() { String::new() } else { format!(" — {author}") }), String::new()]);
    }
    let det = &report["detected"];
    let labels = [("precios", "Precios"), ("telefonos", "Teléfonos"), ("codigos", "Códigos"), ("ruc", "RUC")];
    if labels.iter().any(|(k, _)| det[*k].as_array().map(|x| !x.is_empty()).unwrap_or(false)) {
        out.extend(["## Datos detectados (descripción + pantalla + audio)".into(), String::new()]);
        for (k, label) in labels {
            let vals: Vec<&str> = det[k].as_array().into_iter().flatten().filter_map(Value::as_str).take(15).collect();
            if !vals.is_empty() {
                out.push(format!("- **{label}:** {}", vals.join(", ")));
            }
        }
        out.push(String::new());
    }
    let stickers: Vec<&str> = m["on_screen_text_tiktok"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
    if !stickers.is_empty() {
        out.extend(["## Texto en pantalla (oficial de TikTok)".into(), String::new()]);
        out.extend(stickers.iter().map(|t| format!("- {}", q(t))));
        out.push(String::new());
    }
    let frames = &report["frames"];
    if let Some(list) = frames["frames"].as_array().filter(|l| !l.is_empty()) {
        out.extend(["## Cuadros clave".into(), String::new(), format!("![Hoja de contacto]({})", s(frames, "contact_sheet")), String::new(),
                    "| # | Segundo | Texto en pantalla (OCR) | Archivo |".into(), "|---|---|---|---|".into()]);
        for f in list {
            let text: String = q(s(f, "ocr_text")).replace('|', "/").chars().take(160).collect();
            out.push(format!("| {} | {} | {} | [ver]({}) |", i(f, "index"), s(f, "timestamp"), if text.is_empty() { "—".into() } else { text }, s(f, "file")));
        }
        out.push(String::new());
    }
    out.extend(["## Transcripción".into(), String::new()]);
    let t = &report["transcript"];
    match t["segments"].as_array().filter(|x| !x.is_empty()) {
        Some(segs) => out.extend(segs.iter().map(|x| format!("- `[{}]` {}", mmss(x["start"].as_f64().unwrap_or(0.0)), s(x, "text")))),
        None => out.push(format!("_Sin transcripción_{}", if s(t, "error").is_empty() { String::new() } else { format!(": {}", s(t, "error")) })),
    }
    out.push(String::new());
    if let Some(cs) = report["comments"].get("summary") {
        out.extend(["## Comentarios".into(), String::new(),
            format!("- Obtenidos: **{}** ({} de primer nivel + {} respuestas) · TikTok reporta {}", i(cs, "total_fetched"), i(cs, "top_level"), i(cs, "replies_fetched"), fmt_int(&cs["total_reported_by_tiktok"])),
            format!("- Personas distintas: {} · Mensajes del creador: {}", i(cs, "unique_commenters"), i(cs, "creator_messages")),
            format!("- Preguntas de primer nivel: **{}** · respondidas por el creador: {} · **sin respuesta: {}**", i(cs, "questions_top_level"), i(cs, "questions_answered_by_creator"), i(cs, "questions_unanswered_by_creator")),
            format!("- Comentarios de clientes sin respuesta del creador: {}", i(cs, "top_level_without_creator_reply")),
            format!("- Periodo: {} → {}", s(cs, "first_comment").get(..10).unwrap_or("—"), s(cs, "last_comment").get(..10).unwrap_or("—")),
            String::new(), "| Qué piden los clientes | Comentarios (todos los niveles) | Solo primer nivel |".into(), "|---|---|---|".into()]);
        for (k, label) in CATEGORIES {
            out.push(format!("| {label} | {} | {} |", i(&cs["categories_all_messages"], k), i(&cs["categories_top_level"], k)));
        }
        out.push(String::new());
        let section = |out: &mut Vec<String>, title: &str, key: &str, n: usize, f: &dyn Fn(&Value) -> String| {
            if let Some(list) = cs[key].as_array().filter(|l| !l.is_empty()) {
                out.extend([format!("### {title}"), String::new()]);
                out.extend(list.iter().take(n).map(f));
                out.push(String::new());
            }
        };
        section(&mut out, "Preguntas sin respuesta del creador (más likes primero)", "unanswered_questions", 15,
                &|c| format!("- @{} ({} ♥, {}): {}", s(c, "user"), i(c, "likes"), s(c, "date").get(..10).unwrap_or(""), q(s(c, "text"))));
        section(&mut out, "Lo que responde el creador", "creator_answers", 20,
                &|c| if s(c, "reply_to").is_empty() { format!("- {}", q(s(c, "text"))) } else { format!("- → @{}: {}", s(c, "reply_to"), q(s(c, "text"))) });
        section(&mut out, "Comentarios con más likes", "top_liked", 8, &|c| format!("- @{} ({} ♥): {}", s(c, "user"), i(c, "likes"), q(s(c, "text"))));
        out.extend(["Árbol completo: [comentarios.md](comentarios.md) · datos: `comentarios.json`".into(), String::new()]);
    }
    if let Some(w) = report["warnings"].as_array().filter(|w| !w.is_empty()) {
        out.extend(["## Avisos".into(), String::new()]);
        out.extend(w.iter().filter_map(Value::as_str).map(|x| format!("- {x}")));
        out.push(String::new());
    }
    out.extend(["---".into(), format!("Generado por transcriptex {} tiktok · {}", env!("CARGO_PKG_VERSION"), s(report, "generated_at")), String::new()]);
    out.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tiktok::client::{normalize_comment, TikTokRef};

    fn raw(cid: &str, text: &str, uid: &str, user: &str, t: i64, replies: i64, reply_to: &str, likes: i64) -> Comment {
        normalize_comment(&json!({"cid": cid, "text": text, "create_time": t, "digg_count": likes, "reply_comment_total": replies,
                                  "reply_to_reply_id": reply_to, "user": {"uid": uid, "unique_id": user}}))
    }

    #[test]
    fn classification() {
        assert!(classify_comment("¿Cuánto está la caja?").contains(&"precio".to_string()));
        assert!(classify_comment("yo solo quiero 1 unidad").contains(&"unidad_o_minimo".to_string()));
        assert!(classify_comment("hacen envíos a Arequipa?").contains(&"envio_provincia".to_string()));
        assert!(classify_comment("pásame tu wsp").contains(&"contacto_whatsapp".to_string()));
        assert!(classify_comment("dónde queda la tienda").contains(&"direccion".to_string()));
        assert!(classify_comment("tienen catálogo?").contains(&"catalogo".to_string()));
        assert!(classify_comment("qué bonito 😍").is_empty());
    }

    #[test]
    fn tree_and_summary() {
        let mut top = vec![raw("2", "precio x mayor?", "u1", "cliente", 300, 2, "0", 5),
                           raw("1", "envían a provincia?", "u2", "ana", 100, 0, "0", 0),
                           raw("3", "lindo", "u3", "leo", 400, 0, "0", 0)];
        top[0].replies = vec![raw("21", "S/25 caja de 15, escríbenos al wsp", "c", "tienda", 350, 0, "0", 0),
                              raw("22", "gracias", "u1", "cliente", 360, 0, "21", 0)];
        let tree = build_comment_tree(&top, "c", "tienda");
        let ids: Vec<&str> = tree.iter().map(|n| n["cid"].as_str().unwrap()).collect();
        assert_eq!(ids, vec!["1", "2", "3"]);
        assert_eq!(tree[1]["creator_replied"], true);
        assert_eq!(tree[1]["replies"][1]["reply_to"], "tienda");
        let sm = summarize_comments(&tree, Some(5));
        assert_eq!(sm["questions_top_level"], 2);
        assert_eq!(sm["questions_unanswered_by_creator"], 1);
        assert_eq!(sm["unanswered_questions"][0]["user"], "ana");
        assert_eq!(sm["categories_top_level"]["envio_provincia"], 1);
        assert_eq!(sm["creator_messages"], 1);
        let md = render_comments_md(&json!({"author": {"username": "tienda"}, "id": "1"}), &tree);
        assert!(md.contains("sin respuesta del creador"));
    }

    #[test]
    fn metadata_and_summary() {
        let item = json!({
            "id": "7717849861403446548", "desc": "Mayorista #importaciones #CentroDeLima", "createTime": "1796951964",
            "author": {"id": "c", "uniqueId": "tienda", "nickname": "Tienda", "signature": "SOLO CAJA\nWA946095416"},
            "authorStats": {"followerCount": 94400, "heartCount": 278400, "videoCount": 2716},
            "stats": {"playCount": 14900, "diggCount": 198, "commentCount": 17, "shareCount": 129, "collectCount": "43"},
            "music": {"id": "1", "title": "sonido original", "authorName": "Tienda", "original": true},
            "video": {"duration": 59}, "textExtra": [{"hashtagName": "importaciones"}],
            "stickersOnItem": [{"stickerText": ["S/25 x caja de 15 "]}], "locationCreated": "PE"
        });
        let r = TikTokRef { kind: "video".into(), url: String::new(), username: "tienda".into(), item_id: "7717849861403446548".into() };
        let m = build_metadata(&r, Some(&item), &json!({}));
        assert_eq!(m["stats"]["saves"], 43);
        assert_eq!(m["author"]["followers"], 94400);
        assert_eq!(m["author"]["bio_contacts"]["phones"], json!(["946095416"]));
        assert_eq!(m["hashtags"], json!(["importaciones", "CentroDeLima"]));
        assert_eq!(m["created"], "2026-12-10T20:19:24-05:00");
        assert_eq!(m["on_screen_text_tiktok"], json!(["S/25 x caja de 15"]));
        let fallback = build_metadata(&r, None, &json!({"id": "5", "view_count": 10, "uploader": "tienda", "duration": 9}));
        assert_eq!((fallback["stats"]["views"].as_i64(), fallback["duration_s"].as_i64()), (Some(10), Some(9)));
        let report = json!({"metadata": m, "transcript": {"segments": [{"start": 0.0, "end": 1.0, "text": "hola"}]},
                            "frames": {}, "comments": null, "detected": {"precios": ["S/25"]}, "warnings": [], "generated_at": "x"});
        let md = render_summary_md(&report);
        assert!(md.contains("94 400 seguidores"), "{md}");
        assert!(md.contains("S/25"));
    }
}
