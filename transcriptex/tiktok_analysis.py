"""
tiktok_analysis.py — Análisis completo de un link de TikTok en una carpeta ordenada.

Por cada video o carrusel entrega:

- ``metadata.json``: autor (seguidores, bio, enlaces detectados), descripción,
  hashtags, fecha, duración, vistas, likes, comentarios, compartidos,
  guardados, música, id y URL.
- ``transcripcion.txt|.srt|.json``: lo que se dice, con tiempos (Whisper local).
- ``frames/``: cuadros clave sin duplicados, con su segundo, texto OCR y una
  hoja de contacto ``frames/contact_sheet.jpg``.
- ``comentarios.json`` y ``comentarios.md``: árbol comentario → respuestas en
  orden cronológico, con autor, fecha, likes y si respondió el creador.
- ``analisis.json`` (todo junto) y ``RESUMEN.md`` (lectura rápida).

Las tres tareas lentas corren en paralelo: comentarios (red), OCR de cuadros
(CPU) y transcripción (GPU si existe).
"""
from __future__ import annotations

import json
import os
import re
import shutil
import sys
import tempfile
import time
import unicodedata
from collections import Counter
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass, field
from datetime import datetime
from pathlib import Path
from typing import Any

from transcriptex.tiktok_client import (
    LIMA_TZ, TikTokClient, TikTokRef, list_profile_videos, log, parse_tiktok_url,
    pick_top_videos, to_lima_iso,
)

ANALYSIS_VERSION = 1

# ---------------------------------------------------------------------------
# Clasificación de comentarios (mayoristas: qué pregunta el cliente)
# ---------------------------------------------------------------------------

_PROVINCES = (
    "arequipa|cusco|cuzco|trujillo|piura|chiclayo|puno|juliaca|ica|huancayo|tacna|tumbes|cajamarca|"
    "ayacucho|huanuco|pucallpa|iquitos|tarapoto|moquegua|chimbote|huaraz|abancay|andahuaylas|"
    "puerto maldonado|chincha|pisco|huacho|barranca|jaen|sullana|talara|moyobamba|cerro de pasco|"
    "huancavelica|amazonas|loreto|ucayali|san martin|lambayeque|la libertad|ancash|apurimac|"
    "madre de dios|pasco|junin|selva|sierra|norte|sur"
)
CATEGORY_PATTERNS: dict[str, re.Pattern[str]] = {
    "precio": re.compile(
        r"\bprecio|\bpreci|\bcuanto|\bcuesta|\bcosto|\bvale\b|\bvalen\b|\ba como\b|\bs/|\bsoles\b|\bprice"),
    "catalogo": re.compile(
        r"catalog|\blista\b|\bmodelos\b|\bque mas (tienen|hay|venden)|\bmas fotos\b|\bvariedad|\bstock\b|\bcolores\b"),
    "unidad_o_minimo": re.compile(
        r"unidad|\bx ?1\b|\bsolo (1|uno|una)\b|\buna sola\b|\bun solo\b|minimo|por mayor|por menor|\bmenor\b|"
        r"docena|\bcaja|cajon|\bcuant[oa]s? (piezas|unidades|vienen|trae)|\bpiezas\b|\bsuelt[oa]s?\b|\bmayorista"),
    "envio_provincia": re.compile(
        r"\benvi|\bmandan|\bmandas|\bmanda[ns]?\b|provincia|delivery|shalom|olva|marvisur|agencia|\bllega|"
        r"departament|\ba nivel nacional|\btodo el peru|\b(" + _PROVINCES + r")\b"),
    "direccion": re.compile(
        r"direcc|ubicac|ubicad|\bdonde\b|\bdnd\b|\btienda\b|\blocal\b|galeria|\bstand\b|\bqueda\b|\bmapa\b|"
        r"\bjiron\b|\bjr\b|\bavenida\b|\bgamarra\b|\bmesa redonda\b|\bcentro de lima\b"),
    "contacto_whatsapp": re.compile(
        r"whats|\bwsp|\bwasap|\bwasa|\bwhasap|\bwa\b|\bnumero\b|\bnum\b|\bnro\b|\bcel\b|celular|contacto|"
        r"\binfo\b|informacion|\binbox\b|\bdm\b|privado|\bescrib|\bmensaje|\b9\d{8}\b"),
    "interes_compra": re.compile(
        r"\bquiero\b|\bme interesa|\binteresad|\bpedido|\bcomprar|\bcompro\b|\bsepar|\bencarg|\bnecesito\b|\bme llevo\b"),
}
CATEGORY_LABELS = {
    "precio": "Preguntan precio",
    "catalogo": "Piden catálogo o más modelos",
    "unidad_o_minimo": "Venta por unidad / mínimo / por mayor",
    "envio_provincia": "Envío a provincia / delivery",
    "direccion": "Dirección o ubicación",
    "contacto_whatsapp": "Contacto, número o WhatsApp",
    "interes_compra": "Intención de compra",
}


def _norm(value: str) -> str:
    value = unicodedata.normalize("NFKD", value or "")
    value = "".join(ch for ch in value if not unicodedata.combining(ch))
    return re.sub(r"\s+", " ", value.lower())


def classify_comment(text: str) -> list[str]:
    normalized = _norm(text)
    return [name for name, pattern in CATEGORY_PATTERNS.items() if pattern.search(normalized)]


def is_question(text: str, categories: list[str]) -> bool:
    asks = [c for c in categories if c != "interes_compra"]
    return "?" in (text or "") or "¿" in (text or "") or bool(asks)


# ---------------------------------------------------------------------------
# Árbol y resumen de comentarios
# ---------------------------------------------------------------------------

def build_comment_tree(raw_comments: list[dict[str, Any]], creator_uid: str,
                       creator_username: str = "") -> list[dict[str, Any]]:
    """Ordena por tiempo, marca al creador, resuelve a quién responde cada respuesta."""
    def is_creator(user: dict[str, Any]) -> bool:
        return bool((creator_uid and user.get("uid") == creator_uid) or
                    (creator_username and user.get("username", "").lower() == creator_username.lower()))

    tree = []
    for comment in sorted(raw_comments, key=lambda c: (c.get("create_time") or 0, c["cid"])):
        replies = sorted(comment.get("replies") or [], key=lambda r: (r.get("create_time") or 0, r["cid"]))
        by_id = {r["cid"]: r for r in replies}
        node_replies = []
        for reply in replies:
            target = by_id.get(reply.get("reply_to_reply_id") or "")
            node_replies.append({
                **{k: v for k, v in reply.items() if k not in ("replies", "reply_total")},
                "by_creator": is_creator(reply["user"]),
                "reply_to": (target or comment)["user"].get("username", ""),
                "categories": classify_comment(reply["text"]),
            })
        categories = classify_comment(comment["text"])
        creator_replies = [r for r in node_replies if r["by_creator"]]
        tree.append({
            **{k: v for k, v in comment.items() if k != "replies"},
            "by_creator": is_creator(comment["user"]),
            "categories": categories,
            "is_question": is_question(comment["text"], categories),
            "creator_replied": bool(creator_replies),
            "replies_fetched": len(node_replies),
            "replies": node_replies,
        })
    for number, node in enumerate(tree, start=1):
        node["order"] = number
    return tree


def summarize_comments(tree: list[dict[str, Any]], total_reported: int | None = None) -> dict[str, Any]:
    customers = [c for c in tree if not c["by_creator"]]
    all_customer_messages = customers + [r for c in tree for r in c["replies"] if not r["by_creator"]]
    categories = Counter(cat for msg in all_customer_messages for cat in msg["categories"])
    top_level_categories = Counter(cat for c in customers for cat in c["categories"])
    questions = [c for c in customers if c["is_question"]]
    unanswered = [c for c in questions if not c["creator_replied"]]
    creator_messages = [c for c in tree if c["by_creator"]] + [r for c in tree for r in c["replies"] if r["by_creator"]]
    days = Counter((c.get("date") or "")[:10] for c in tree + [r for c in tree for r in c["replies"]] if c.get("date"))
    users = {m["user"].get("uid") or m["user"].get("username") for m in all_customer_messages}
    replies_fetched = sum(c["replies_fetched"] for c in tree)
    replies_reported = sum(c.get("reply_total") or 0 for c in tree)

    def brief(c: dict[str, Any]) -> dict[str, Any]:
        return {"cid": c["cid"], "user": c["user"].get("username"), "date": c.get("date"),
                "likes": c.get("likes", 0), "text": c["text"], "categories": c.get("categories", [])}

    return {
        "total_reported_by_tiktok": total_reported,
        "top_level": len(tree),
        "replies_fetched": replies_fetched,
        "replies_reported": replies_reported,
        "total_fetched": len(tree) + replies_fetched,
        "unique_commenters": len(users - {""}),
        "creator_messages": len(creator_messages),
        "categories_all_messages": {k: categories.get(k, 0) for k in CATEGORY_PATTERNS},
        "categories_top_level": {k: top_level_categories.get(k, 0) for k in CATEGORY_PATTERNS},
        "questions_top_level": len(questions),
        "questions_answered_by_creator": len(questions) - len(unanswered),
        "questions_unanswered_by_creator": len(unanswered),
        "top_level_without_creator_reply": sum(1 for c in customers if not c["creator_replied"]),
        "liked_by_creator": sum(1 for m in all_customer_messages if m.get("liked_by_creator")),
        "first_comment": tree[0]["date"] if tree else "",
        "last_comment": max((c.get("date") or "" for c in tree), default=""),
        "per_day": dict(sorted(days.items())),
        "top_liked": [brief(c) for c in sorted(customers, key=lambda c: -c.get("likes", 0))[:10]],
        "unanswered_questions": [brief(c) for c in sorted(unanswered, key=lambda c: -c.get("likes", 0))[:25]],
        "creator_answers": [
            {"date": m.get("date"), "text": m["text"], "reply_to": m.get("reply_to", "")}
            for m in sorted(creator_messages, key=lambda m: m.get("create_time") or 0)
        ][:40],
    }


# ---------------------------------------------------------------------------
# Metadatos
# ---------------------------------------------------------------------------

URL_RE = re.compile(r"(?:https?://|www\.)[^\s]+|\b[\w.-]+\.(?:com|pe|net|org|link|me|bio|shop|store)(?:/[^\s]*)?", re.I)
EMAIL_RE = re.compile(r"[\w.+-]+@[\w-]+\.[\w.]+")
PHONE_RE = re.compile(r"(?:\+?51[\s-]?)?9\d{2}[\s-]?\d{3}[\s-]?\d{3}\b")


def detect_contacts(text: str) -> dict[str, list[str]]:
    text = text or ""
    emails = list(dict.fromkeys(EMAIL_RE.findall(text)))
    urls = [u for u in dict.fromkeys(URL_RE.findall(text)) if not any(u in e for e in emails)]
    phones = list(dict.fromkeys(re.sub(r"[\s-]", "", p) for p in PHONE_RE.findall(text)))
    return {"urls": urls, "emails": emails, "phones": phones,
            "whatsapp_mentioned": bool(re.search(r"whats|\bwsp|\bwa\b|wasap", _norm(text)))}


def _num(*values: Any) -> int | None:
    for value in values:
        try:
            if value not in (None, ""):
                return int(value)
        except (TypeError, ValueError):
            continue
    return None


def build_metadata(ref: TikTokRef, item: dict[str, Any] | None, info: dict[str, Any] | None) -> dict[str, Any]:
    item = item or {}
    info = info or {}
    author = item.get("author") or {}
    author_stats = item.get("authorStatsV2") or item.get("authorStats") or {}
    stats = item.get("statsV2") or item.get("stats") or {}
    music = item.get("music") or {}
    video = item.get("video") or {}
    description = item.get("desc") if item else info.get("description")
    description = description or ""
    hashtags = [x.get("hashtagName") for x in item.get("textExtra") or [] if x.get("hashtagName")]
    hashtags += [x.get("title") for x in item.get("challenges") or [] if x.get("title")]
    hashtags += re.findall(r"#([\wÀ-ɏ]+)", description)
    hashtags = list(dict.fromkeys(h.strip() for h in hashtags if h and h.strip()))
    bio = author.get("signature") or ""
    bio_link = author.get("bioLink") or {}
    created = _num(item.get("createTime"), info.get("timestamp"))
    images = ((item.get("imagePost") or {}).get("images")) or []
    stickers = [t.strip() for s in item.get("stickersOnItem") or [] for t in s.get("stickerText") or [] if t and t.strip()]
    username = author.get("uniqueId") or info.get("uploader") or ref.username
    return {
        "id": str(item.get("id") or info.get("id") or ref.item_id),
        "url": f"https://www.tiktok.com/@{username}/{'photo' if images else 'video'}/{item.get('id') or ref.item_id}",
        "type": "carrusel" if images or ref.kind == "photo" else "video",
        "description": description,
        "hashtags": hashtags,
        "created": to_lima_iso(created),
        "created_epoch": created,
        "duration_s": _num(video.get("duration"), info.get("duration")),
        "image_count": len(images) or None,
        "location_created": item.get("locationCreated") or "",
        "text_language": item.get("textLanguage") or "",
        "stats": {
            "views": _num(stats.get("playCount"), info.get("view_count")),
            "likes": _num(stats.get("diggCount"), info.get("like_count")),
            "comments": _num(stats.get("commentCount"), info.get("comment_count")),
            "shares": _num(stats.get("shareCount"), info.get("repost_count")),
            "saves": _num(stats.get("collectCount"), info.get("save_count")),
            "reposts": _num(stats.get("repostCount")),
        },
        "author": {
            "username": username,
            "nickname": author.get("nickname") or info.get("channel") or "",
            "id": str(author.get("id") or info.get("uploader_id") or ""),
            "sec_uid": author.get("secUid") or info.get("channel_id") or "",
            "profile_url": f"https://www.tiktok.com/@{username}",
            "verified": author.get("verified"),
            "private": author.get("privateAccount"),
            "tiktok_seller": author.get("ttSeller"),
            "followers": _num(author_stats.get("followerCount")),
            "following": _num(author_stats.get("followingCount")),
            "total_likes": _num(author_stats.get("heartCount"), author_stats.get("heart")),
            "videos": _num(author_stats.get("videoCount")),
            "bio": bio,
            "bio_link": bio_link.get("link") if isinstance(bio_link, dict) else None,
            "bio_contacts": detect_contacts(bio),
            "account_created": to_lima_iso(author.get("createTime")),
        },
        "music": {
            "id": str(music.get("id") or ""),
            "title": music.get("title") or info.get("track") or "",
            "author": music.get("authorName") or ", ".join(info.get("artists") or []),
            "original": music.get("original"),
            "album": music.get("album") or "",
            "duration_s": _num(music.get("duration")),
        },
        "on_screen_text_tiktok": stickers,
        "description_contacts": detect_contacts(description),
        "is_ad": item.get("isAd"),
        "ai_generated_label": item.get("IsAigc") or item.get("aigcLabelType") or None,
        "comments_enabled": item.get("itemCommentStatus", 0) == 0 if item else None,
        "sources": {"page_json": bool(item), "yt_dlp": bool(info)},
    }


# ---------------------------------------------------------------------------
# Configuración y orquestación
# ---------------------------------------------------------------------------

@dataclass
class TikTokConfig:
    output_dir: Path
    max_frames: int = 12
    sample_fps: float = 2.0
    transcribe: bool = True
    frames: bool = True
    comments: bool = True
    replies: bool = True
    max_comments: int = 0
    language: str = "es"
    model: str = "large-v3-turbo"
    device: str = "auto"
    compute_type: str = "auto"
    beam_size: int = 1
    batch_size: int = 0
    keep_video: bool = False
    verbose: bool = False
    quiet: bool = False
    top: int = 5
    scan: int = 30
    extra: dict[str, Any] = field(default_factory=dict)


def _say(config: TikTokConfig, message: str) -> None:
    if not config.quiet:
        log(message)


def _download_video(url: str, directory: Path, verbose: bool) -> tuple[Path, dict[str, Any]]:
    from transcriptex.dependency_manager import ensure_yt_dlp
    ensure_yt_dlp()
    import yt_dlp
    opts = {
        "quiet": not verbose, "no_warnings": not verbose, "noprogress": True,
        # H.264 decodifica en cualquier OpenCV/PyAV; 1080p mejora el OCR de letra chica.
        "format": "b[vcodec^=h264][height<=1920]/b[vcodec^=avc][height<=1920]/b",
        "outtmpl": str(directory / "video.%(ext)s"), "noplaylist": True,
        "retries": 3, "socket_timeout": 30,
    }
    with yt_dlp.YoutubeDL(opts) as ydl:
        info = ydl.extract_info(url, download=True) or {}
        info = ydl.sanitize_info(info)
    files = [p for p in directory.glob("video.*") if p.suffix not in (".part", ".ytdl")]
    if not files:
        raise RuntimeError("yt-dlp no descargó el video")
    return files[0], info


def _segments_payload(segments: list[Any]) -> list[dict[str, Any]]:
    return [{"start": round(float(s.start), 2), "end": round(float(s.end), 2), "text": s.text.strip()}
            for s in segments if s.text.strip()]


def _srt_ts(seconds: float) -> str:
    ms = max(0, round(seconds * 1000))
    h, rem = divmod(ms, 3_600_000)
    m, rem = divmod(rem, 60_000)
    s, ms = divmod(rem, 1000)
    return f"{h:02d}:{m:02d}:{s:02d},{ms:03d}"


def _mmss(seconds: float) -> str:
    m, s = divmod(max(0.0, float(seconds)), 60)
    return f"{int(m):02d}:{s:04.1f}"


def _write_transcript(segments: list[dict[str, Any]], directory: Path) -> dict[str, str]:
    (directory / "transcripcion.json").write_text(json.dumps(segments, ensure_ascii=False, indent=1), encoding="utf-8")
    (directory / "transcripcion.txt").write_text(
        "".join(f"[{_mmss(s['start'])}] {s['text']}\n" for s in segments), encoding="utf-8")
    (directory / "transcripcion.srt").write_text("".join(
        f"{i}\n{_srt_ts(s['start'])} --> {_srt_ts(s['end'])}\n{s['text']}\n\n" for i, s in enumerate(segments, 1)),
        encoding="utf-8")
    return {"txt": "transcripcion.txt", "srt": "transcripcion.srt", "json": "transcripcion.json"}


def item_directory(root: Path, metadata: dict[str, Any]) -> Path:
    username = re.sub(r"[^\w.-]+", "_", metadata["author"]["username"] or "tiktok")
    date = (metadata.get("created") or "")[:10] or "sin-fecha"
    return root / f"@{username}" / f"{date}_{metadata['id']}"


class TikTokAnalyzer:
    def __init__(self, config: TikTokConfig, engine: Any = None, ocr: Any = None):
        self.config = config
        self.client = TikTokClient(verbose=config.verbose)
        self._engine = engine
        self._ocr = ocr

    @property
    def engine(self):
        if self._engine is None:
            from transcriptex.asr_engine import ASREngine
            self._engine = ASREngine(self.config.model, self.config.device, self.config.compute_type)
        return self._engine

    @property
    def ocr(self):
        if self._ocr is None:
            from transcriptex.keyframes import OCREngine
            self._ocr = OCREngine()
        return self._ocr

    # -- entrada pública -----------------------------------------------------
    def expand(self, inputs: list[str]) -> tuple[list[TikTokRef], list[dict[str, Any]]]:
        """Convierte links (videos, fotos, perfiles) en una lista de items a analizar."""
        refs: list[TikTokRef] = []
        profiles: list[dict[str, Any]] = []
        for raw in inputs:
            ref = parse_tiktok_url(raw)
            if ref.kind != "profile":
                refs.append(ref)
                continue
            _say(self.config, f"perfil @{ref.username}: revisando sus últimos {self.config.scan} videos")
            videos = list_profile_videos(ref.username, scan=self.config.scan, verbose=self.config.verbose)
            top = pick_top_videos(videos, self.config.top) if videos else []
            profiles.append({"username": ref.username, "scanned": len(videos), "videos": videos,
                             "selected": [v["id"] for v in top]})
            for video in top:
                refs.append(parse_tiktok_url(video["url"]))
        unique = list({r.item_id: r for r in refs}.values())
        return unique, profiles

    def analyze(self, ref: TikTokRef) -> dict[str, Any]:
        config = self.config
        started = time.perf_counter()
        timing: dict[str, float] = {}
        warnings: list[str] = []

        t0 = time.perf_counter()
        try:
            item = self.client.fetch_item(ref.url)
        except Exception as exc:
            item = None
            warnings.append(f"página del video no disponible: {exc}")
        if item is None:
            warnings.append("sin JSON de la página: seguidores, bio y texto oficial en pantalla pueden faltar")
        timing["page_s"] = round(time.perf_counter() - t0, 2)
        item_id = str((item or {}).get("id") or ref.item_id)
        is_carousel = bool(((item or {}).get("imagePost") or {}).get("images")) or ref.kind == "photo"

        pool = ThreadPoolExecutor(max_workers=3)
        comments_future = None
        if config.comments:
            comments_future = pool.submit(self._comments, item_id)

        info: dict[str, Any] = {}
        frames: list[Any] = []
        frame_stats: dict[str, Any] = {}
        segments: list[dict[str, Any]] = []
        transcript_source = ""
        transcript_error = ""
        temp = Path(tempfile.mkdtemp(prefix="transcriptex-tiktok-"))
        try:
            if is_carousel:
                if config.frames:
                    t0 = time.perf_counter()
                    frames = self._carousel_frames(item or {}, warnings)
                    frame_stats = {"photos": len(frames)}
                    timing["frames_s"] = round(time.perf_counter() - t0, 2)
                if config.transcribe:
                    warnings.append("carrusel de fotos: solo trae música de fondo, no se transcribe")
            elif config.frames or config.transcribe or config.keep_video:
                t0 = time.perf_counter()
                video_path, info = _download_video(ref.url, temp, config.verbose)
                timing["download_s"] = round(time.perf_counter() - t0, 2)
                _say(config, f"{item_id}: video descargado ({video_path.stat().st_size // 1024} KB)")
                frames_future = None
                if config.frames:
                    frames_future = pool.submit(self._video_frames, video_path, item or {})
                if config.transcribe:
                    t0 = time.perf_counter()
                    try:
                        raw_segments, asr_info, _ = self.engine.transcribe_file(
                            str(video_path), batch_size=config.batch_size, beam_size=max(1, config.beam_size),
                            language=config.language or None)
                        segments = _segments_payload(raw_segments)
                        transcript_source = f"asr:{self.engine.model_size}:{getattr(asr_info, 'language', '')}"
                    except Exception as exc:
                        transcript_error = str(exc)
                        warnings.append(f"transcripción falló: {exc}")
                    timing["transcribe_s"] = round(time.perf_counter() - t0, 2)
                if frames_future is not None:
                    try:
                        frames, frame_stats, timing["frames_s"] = frames_future.result()
                    except Exception as exc:
                        warnings.append(f"cuadros clave fallaron: {exc}")
                if config.keep_video:
                    self._kept_video = video_path
            comments = None
            if comments_future is not None:
                try:
                    comments, timing["comments_s"] = comments_future.result()
                except Exception as exc:
                    warnings.append(f"comentarios no disponibles: {exc}")

            metadata = build_metadata(ref, item, info)
            directory = item_directory(config.output_dir, metadata)
            directory.mkdir(parents=True, exist_ok=True)
            report = self._write(directory, metadata, segments, transcript_source, transcript_error,
                                 frames, frame_stats, comments, warnings, info, temp)
        finally:
            pool.shutdown(wait=True)
            shutil.rmtree(temp, ignore_errors=True)
        timing["total_s"] = round(time.perf_counter() - started, 2)
        report["timing"] = timing
        self._finalize_json(Path(report["output_dir"]), report)
        _say(config, f"{item_id}: listo en {timing['total_s']} s → {report['output_dir']}")
        return report

    # -- tareas ----------------------------------------------------------------
    def _comments(self, item_id: str) -> tuple[dict[str, Any], float]:
        t0 = time.perf_counter()
        last = [0.0]

        def progress(message: str) -> None:
            if time.perf_counter() - last[0] > 3:
                last[0] = time.perf_counter()
                _say(self.config, f"{item_id}: {message}")

        data = self.client.fetch_comments(item_id, max_comments=self.config.max_comments,
                                          with_replies=self.config.replies, progress=progress)
        return data, round(time.perf_counter() - t0, 2)

    def _video_frames(self, video_path: Path, item: dict[str, Any]):
        from transcriptex.keyframes import extract_keyframes
        t0 = time.perf_counter()
        username = ((item.get("author") or {}).get("uniqueId")) or ""
        frames, stats = extract_keyframes(video_path, max_frames=self.config.max_frames,
                                          sample_fps=self.config.sample_fps, ocr=self.ocr,
                                          ignore_text=["TikTok", username, "@" + username],
                                          verbose=self.config.verbose)
        return frames, stats, round(time.perf_counter() - t0, 2)

    def _carousel_frames(self, item: dict[str, Any], warnings: list[str]):
        from transcriptex.keyframes import frames_from_images
        images = []
        for number, image in enumerate((item.get("imagePost") or {}).get("images") or []):
            urls = ((image.get("imageURL") or {}).get("urlList")) or []
            for url in urls:
                try:
                    request_headers = dict(self.client.headers)
                    import urllib.request
                    with self.client.opener.open(urllib.request.Request(url, headers=request_headers),
                                                 timeout=30) as response:
                        images.append((url, response.read()))
                    break
                except Exception as exc:
                    warnings.append(f"foto {number + 1} no descargada: {exc}")
        username = ((item.get("author") or {}).get("uniqueId")) or ""
        return frames_from_images(images, ocr=self.ocr, ignore_text=["TikTok", username, "@" + username])

    # -- salida ------------------------------------------------------------------
    def _write(self, directory: Path, metadata: dict[str, Any], segments, transcript_source, transcript_error,
               frames, frame_stats, comments, warnings, info, temp: Path) -> dict[str, Any]:
        from transcriptex.keyframes import consolidate_text, detect_entities
        (directory / "metadata.json").write_text(json.dumps(metadata, ensure_ascii=False, indent=1), encoding="utf-8")
        files: dict[str, Any] = {"metadata": "metadata.json"}

        transcript = {"source": transcript_source, "error": transcript_error, "segments": segments,
                      "text": " ".join(s["text"] for s in segments)}
        if segments:
            files["transcript"] = _write_transcript(segments, directory)

        frames_report: dict[str, Any] = {"stats": frame_stats, "frames": [], "on_screen_text": []}
        if frames:
            from transcriptex.keyframes import contact_sheet, save_frames
            frames_dir = directory / "frames"
            if frames_dir.exists():
                shutil.rmtree(frames_dir)
            frames_report["frames"] = save_frames(frames, frames_dir)
            sheet = contact_sheet(frames, frames_dir / "contact_sheet.jpg",
                                  title=f"@{metadata['author']['username']} · {metadata['id']} · {metadata.get('created', '')[:10]}")
            frames_report["contact_sheet"] = f"frames/{sheet.name}" if sheet else None
            frames_report["on_screen_text"] = consolidate_text(frames)
            files["frames"] = "frames/"
            files["contact_sheet"] = frames_report["contact_sheet"]
            (directory / "frames.json").write_text(json.dumps(frames_report, ensure_ascii=False, indent=1),
                                                   encoding="utf-8")
            files["frames_json"] = "frames.json"

        comments_report: dict[str, Any] | None = None
        if comments is not None:
            tree = build_comment_tree(comments["comments"], metadata["author"]["id"], metadata["author"]["username"])
            summary = summarize_comments(tree, comments.get("total_reported"))
            comments_report = {"summary": summary, "tree": tree, "reply_errors": comments.get("reply_errors", [])}
            if comments.get("reply_errors"):
                warnings.append(f"{len(comments['reply_errors'])} hilos de respuestas no se pudieron leer")
            (directory / "comentarios.json").write_text(json.dumps(comments_report, ensure_ascii=False, indent=1),
                                                       encoding="utf-8")
            (directory / "comentarios.md").write_text(render_comments_md(metadata, tree), encoding="utf-8")
            files["comments"] = "comentarios.json"
            files["comments_md"] = "comentarios.md"

        all_text = "\n".join([
            metadata.get("description", ""), "\n".join(metadata.get("on_screen_text_tiktok") or []),
            "\n".join(x["text"] for x in frames_report.get("on_screen_text", [])), transcript["text"],
        ])
        entities = detect_entities(all_text)
        if getattr(self, "_kept_video", None):
            target = directory / ("video" + self._kept_video.suffix)
            shutil.move(str(self._kept_video), target)
            files["video"] = target.name
            self._kept_video = None

        report = {
            "success": True,
            "analysis_version": ANALYSIS_VERSION,
            "generated_at": datetime.now(LIMA_TZ).isoformat(timespec="seconds"),
            "input_url": metadata["url"],
            "output_dir": str(directory),
            "files": files,
            "metadata": metadata,
            "transcript": transcript,
            "frames": frames_report,
            "comments": comments_report,
            "detected": entities,
            "warnings": warnings,
        }
        (directory / "RESUMEN.md").write_text(render_summary_md(report), encoding="utf-8")
        files["summary_md"] = "RESUMEN.md"
        files["analysis"] = "analisis.json"
        return report

    def _finalize_json(self, directory: Path, report: dict[str, Any]) -> None:
        (directory / "analisis.json").write_text(json.dumps(report, ensure_ascii=False, indent=1), encoding="utf-8")


# ---------------------------------------------------------------------------
# Markdown
# ---------------------------------------------------------------------------

def _fmt_int(value: Any) -> str:
    return f"{value:,}".replace(",", " ") if isinstance(value, int) else "—"


def _quote(text: str) -> str:
    return re.sub(r"\s+", " ", text or "").strip()


def render_comments_md(metadata: dict[str, Any], tree: list[dict[str, Any]]) -> str:
    lines = [f"# Comentarios de @{metadata['author']['username']} · {metadata['id']}", "",
             f"Orden cronológico (hora de Lima). ★ = creador, ♥ = le dio like el creador, "
             f"📌 = fijado. Total de primer nivel: {len(tree)}.", ""]
    for node in tree:
        flags = ("★ " if node["by_creator"] else "") + ("♥ " if node.get("liked_by_creator") else "") + \
                ("📌 " if node.get("pinned_by_creator") else "")
        cats = f" `{', '.join(node['categories'])}`" if node["categories"] else ""
        status = ""
        if node["is_question"] and not node["by_creator"]:
            status = " — ✅ respondió el creador" if node["creator_replied"] else " — ⚠️ sin respuesta del creador"
        lines.append(f"{node['order']}. {flags}**@{node['user']['username']}** · {node['date'][:16].replace('T', ' ')} · "
                     f"{node['likes']} likes · {node.get('reply_total', 0)} resp.{cats}{status}  ")
        lines.append(f"   {_quote(node['text'])}")
        for reply in node["replies"]:
            flag = "★ " if reply["by_creator"] else ""
            lines.append(f"   - {flag}**@{reply['user']['username']}** → @{reply['reply_to']} · "
                         f"{reply['date'][:16].replace('T', ' ')} · {reply['likes']} likes: {_quote(reply['text'])}")
        if node.get("reply_total", 0) > node["replies_fetched"]:
            lines.append(f"   - _(TikTok reporta {node['reply_total']} respuestas; se obtuvieron {node['replies_fetched']})_")
    return "\n".join(lines) + "\n"


def render_summary_md(report: dict[str, Any]) -> str:
    m = report["metadata"]
    a = m["author"]
    s = m["stats"]
    out = [f"# TikTok @{a['username']} · {m['id']}", "",
           f"<{m['url']}>  ", f"Tipo: **{m['type']}** · Publicado: **{(m.get('created') or '—')[:16].replace('T', ' ')}** (Lima)"
           + (f" · Duración: **{m['duration_s']} s**" if m.get("duration_s") else "")
           + (f" · Fotos: **{m['image_count']}**" if m.get("image_count") else ""), "",
           "## Números", "",
           "| Vistas | Likes | Comentarios | Compartidos | Guardados |", "|---|---|---|---|---|",
           f"| {_fmt_int(s['views'])} | {_fmt_int(s['likes'])} | {_fmt_int(s['comments'])} | "
           f"{_fmt_int(s['shares'])} | {_fmt_int(s['saves'])} |", "",
           "## Autor", "",
           f"- **{a['nickname']}** (@{a['username']}) · {_fmt_int(a['followers'])} seguidores · "
           f"{_fmt_int(a['total_likes'])} likes · {_fmt_int(a['videos'])} videos",
           f"- Bio: {_quote(a['bio']) or '—'}"]
    contacts = a["bio_contacts"]
    if a.get("bio_link"):
        out.append(f"- Enlace de la bio: {a['bio_link']}")
    if contacts["phones"] or contacts["urls"] or contacts["emails"]:
        out.append(f"- Contactos en la bio: {', '.join(contacts['phones'] + contacts['urls'] + contacts['emails'])}")
    out += ["", "## Descripción", "", _quote(m["description"]) or "—", ""]
    if m["hashtags"]:
        out += ["Hashtags: " + " ".join("#" + h for h in m["hashtags"]), ""]
    if m["music"]["title"]:
        out += [f"Música: {m['music']['title']}" + (f" — {m['music']['author']}" if m['music']['author'] else ""), ""]

    det = report.get("detected") or {}
    if any(det.values()):
        out += ["## Datos detectados (descripción + pantalla + audio)", ""]
        labels = {"precios": "Precios", "telefonos": "Teléfonos", "codigos": "Códigos", "ruc": "RUC"}
        for key, label in labels.items():
            if det.get(key):
                out.append(f"- **{label}:** {', '.join(det[key][:15])}")
        out.append("")

    frames = report.get("frames") or {}
    if m.get("on_screen_text_tiktok"):
        out += ["## Texto en pantalla (oficial de TikTok)", ""] + [f"- {_quote(t)}" for t in m["on_screen_text_tiktok"]] + [""]
    if frames.get("frames"):
        out += ["## Cuadros clave", "", f"![Hoja de contacto]({frames.get('contact_sheet')})", "",
                "| # | Segundo | Texto en pantalla (OCR) | Archivo |", "|---|---|---|---|"]
        for f in frames["frames"]:
            out.append(f"| {f['index']} | {f['timestamp']} | {_quote(f['ocr_text']).replace('|', '/')[:160] or '—'} | "
                       f"[ver]({f['file']}) |")
        out.append("")

    transcript = report.get("transcript") or {}
    out += ["## Transcripción", ""]
    if transcript.get("segments"):
        out += [f"- `[{_mmss(x['start'])}]` {x['text']}" for x in transcript["segments"]]
    else:
        out.append(f"_Sin transcripción_{': ' + transcript['error'] if transcript.get('error') else ''}")
    out.append("")

    comments = report.get("comments")
    if comments:
        cs = comments["summary"]
        out += ["## Comentarios", "",
                f"- Obtenidos: **{cs['total_fetched']}** ({cs['top_level']} de primer nivel + {cs['replies_fetched']} respuestas)"
                f" · TikTok reporta {_fmt_int(cs['total_reported_by_tiktok'])}",
                f"- Personas distintas: {cs['unique_commenters']} · Mensajes del creador: {cs['creator_messages']}",
                f"- Preguntas de primer nivel: **{cs['questions_top_level']}** · respondidas por el creador: "
                f"{cs['questions_answered_by_creator']} · **sin respuesta: {cs['questions_unanswered_by_creator']}**",
                f"- Comentarios de clientes sin respuesta del creador: {cs['top_level_without_creator_reply']}",
                f"- Periodo: {cs['first_comment'][:10] or '—'} → {cs['last_comment'][:10] or '—'}", "",
                "| Qué piden los clientes | Comentarios (todos los niveles) | Solo primer nivel |", "|---|---|---|"]
        for key, label in CATEGORY_LABELS.items():
            out.append(f"| {label} | {cs['categories_all_messages'][key]} | {cs['categories_top_level'][key]} |")
        out.append("")
        if cs["unanswered_questions"]:
            out += ["### Preguntas sin respuesta del creador (más likes primero)", ""]
            out += [f"- @{c['user']} ({c['likes']} ♥, {c['date'][:10]}): {_quote(c['text'])}"
                    for c in cs["unanswered_questions"][:15]]
            out.append("")
        if cs["creator_answers"]:
            out += ["### Lo que responde el creador", ""]
            out += [f"- → @{c['reply_to']}: {_quote(c['text'])}" if c.get("reply_to") else f"- {_quote(c['text'])}"
                    for c in cs["creator_answers"][:20]]
            out.append("")
        if cs["top_liked"]:
            out += ["### Comentarios con más likes", ""]
            out += [f"- @{c['user']} ({c['likes']} ♥): {_quote(c['text'])}" for c in cs["top_liked"][:8]]
            out.append("")
        out += ["Árbol completo: [comentarios.md](comentarios.md) · datos: `comentarios.json`", ""]

    if report.get("warnings"):
        out += ["## Avisos", ""] + [f"- {w}" for w in report["warnings"]] + [""]
    out += ["---", f"Generado por transcriptex tiktok · {report['generated_at']}", ""]
    return "\n".join(out)


def run_tiktok(inputs: list[str], config: TikTokConfig) -> dict[str, Any]:
    """Analiza uno o varios links (videos, carruseles o perfiles) reutilizando modelos."""
    analyzer = TikTokAnalyzer(config)
    refs, profiles = analyzer.expand(inputs)
    results = []
    for ref in refs:
        try:
            results.append(analyzer.analyze(ref))
        except Exception as exc:
            print(f"  [tiktok] Falló {ref.url}: {exc}", file=sys.stderr)
            results.append({"success": False, "input_url": ref.url, "error": str(exc),
                            "error_type": type(exc).__name__})
    for profile in profiles:
        directory = config.output_dir / f"@{profile['username']}"
        directory.mkdir(parents=True, exist_ok=True)
        (directory / "perfil.json").write_text(json.dumps(profile, ensure_ascii=False, indent=1), encoding="utf-8")
    index = write_index(config.output_dir, results)
    ok = sum(1 for r in results if r.get("success"))
    return {
        "processed_ok": ok, "failed": len(results) - ok, "output_dir": str(config.output_dir),
        "index": str(index) if index else None, "profiles": [
            {k: v for k, v in p.items() if k != "videos"} for p in profiles],
        "results": [compact_result(r) for r in results],
    }


def compact_result(report: dict[str, Any]) -> dict[str, Any]:
    """Versión corta para el reporte --json (el detalle completo está en analisis.json)."""
    if not report.get("success"):
        return report
    m = report["metadata"]
    cs = (report.get("comments") or {}).get("summary") or {}
    return {
        "success": True, "id": m["id"], "url": m["url"], "author": m["author"]["username"],
        "output_dir": report["output_dir"], "summary_md": str(Path(report["output_dir"]) / "RESUMEN.md"),
        "analysis_json": str(Path(report["output_dir"]) / "analisis.json"),
        "stats": m["stats"], "frames": len((report.get("frames") or {}).get("frames") or []),
        "transcript_segments": len((report.get("transcript") or {}).get("segments") or []),
        "comments_fetched": cs.get("total_fetched"), "questions_unanswered": cs.get("questions_unanswered_by_creator"),
        "detected": report.get("detected"), "warnings": report.get("warnings"), "timing": report.get("timing"),
    }


def write_index(root: Path, results: list[dict[str, Any]]) -> Path | None:
    """Añade/actualiza ``indice.md`` en la carpeta raíz con todos los análisis presentes."""
    root.mkdir(parents=True, exist_ok=True)
    rows = []
    for analysis in sorted(root.glob("@*/*/analisis.json")):
        try:
            data = json.loads(analysis.read_text(encoding="utf-8"))
        except (OSError, json.JSONDecodeError):
            continue
        m = data.get("metadata") or {}
        cs = ((data.get("comments") or {}).get("summary")) or {}
        rel = analysis.parent.relative_to(root).as_posix()
        rows.append((m.get("created") or "", f"| {(m.get('created') or '')[:10]} | @{m.get('author', {}).get('username', '')} | "
                     f"[{m.get('id')}]({rel}/RESUMEN.md) | {_fmt_int((m.get('stats') or {}).get('views'))} | "
                     f"{cs.get('total_fetched', '—')} | {cs.get('questions_unanswered_by_creator', '—')} | "
                     f"{', '.join(((data.get('detected') or {}).get('precios') or [])[:3]) or '—'} |"))
    if not rows:
        return None
    index = root / "indice.md"
    lines = ["# Análisis de TikTok", "", "| Fecha | Cuenta | Video | Vistas | Comentarios | Sin respuesta | Precios |",
             "|---|---|---|---|---|---|---|"] + [row for _, row in sorted(rows, reverse=True)]
    index.write_text("\n".join(lines) + "\n", encoding="utf-8")
    return index
