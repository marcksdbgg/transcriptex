"""
tiktok_client.py — Datos públicos de TikTok sin navegador y sin iniciar sesión.

Fuentes (todas públicas, las mismas que usa la web de TikTok sin cuenta):

- Página del video: el JSON ``__UNIVERSAL_DATA_FOR_REHYDRATION__`` trae autor
  (seguidores, bio), estadísticas, música, hashtags, texto en pantalla
  (``stickersOnItem``) y, en carruseles, la lista de fotos.
- ``/api/comment/list/`` y ``/api/comment/list/reply/``: comentarios y
  respuestas con paginación por cursor.
- yt-dlp: descarga del video y listado de videos de un perfil.

Nunca usa credenciales ni cookies del usuario: solo las cookies anónimas
que TikTok entrega a cualquier visitante durante la misma sesión HTTP.
"""
from __future__ import annotations

import http.cookiejar
import json
import re
import sys
import time
import urllib.error
import urllib.parse
import urllib.request
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass
from datetime import datetime, timedelta, timezone
from typing import Any, Callable

# Perú no usa horario de verano: UTC-5 fijo (evita depender de tzdata en Windows).
LIMA_TZ = timezone(timedelta(hours=-5), "America/Lima")

USER_AGENT = (
    "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) "
    "Chrome/131.0 Safari/537.36"
)
_SHORT_HOSTS = {"vm.tiktok.com", "vt.tiktok.com"}
_VIDEO_RE = re.compile(r"/@([^/?#]+)/(video|photo)/(\d+)")
_PROFILE_RE = re.compile(r"^/@([^/?#]+)/?$")
_REHYDRATION_RE = re.compile(
    r'<script id="__UNIVERSAL_DATA_FOR_REHYDRATION__"[^>]*>(.*?)</script>', re.S
)


@dataclass
class TikTokRef:
    kind: str          # "video", "photo" o "profile"
    url: str           # URL canónica
    username: str = ""
    item_id: str = ""


def is_tiktok_url(value: str) -> bool:
    value = (value or "").strip().replace("＠", "@")
    if "://" not in value:
        value = "https://" + value
    host = urllib.parse.urlparse(value).netloc.lower()
    return host == "tiktok.com" or host.endswith(".tiktok.com")


def _clean_url(raw: str) -> str:
    # Los links copiados de algunas apps traen "＠" (arroba de ancho completo).
    value = (raw or "").strip().replace("＠", "@")
    if not value:
        raise ValueError("Se requiere un link de TikTok")
    if "://" not in value:
        value = "https://" + value
    return value


def parse_tiktok_url(raw: str, resolver: Callable[[str], str] | None = None) -> TikTokRef:
    """Clasifica un link de TikTok (video, carrusel de fotos o perfil).

    Los links cortos (vm.tiktok.com, /t/...) se resuelven con *resolver*
    (por defecto, siguiendo la redirección HTTP).
    """
    value = _clean_url(raw)
    parsed = urllib.parse.urlparse(value)
    host = parsed.netloc.lower()
    if not (host == "tiktok.com" or host.endswith(".tiktok.com")):
        raise ValueError(f"No es un link de TikTok: {raw}")
    if host in _SHORT_HOSTS or parsed.path.startswith("/t/"):
        resolved = (resolver or resolve_redirect)(value)
        if resolved == value:
            raise ValueError(f"No se pudo resolver el link corto: {raw}")
        return parse_tiktok_url(resolved, resolver)
    path = urllib.parse.unquote(parsed.path)
    match = _VIDEO_RE.search(path)
    if match:
        user, kind, item_id = match.groups()
        return TikTokRef(kind, f"https://www.tiktok.com/@{user}/{kind}/{item_id}", user, item_id)
    match = _PROFILE_RE.match(path)
    if match:
        user = match.group(1)
        return TikTokRef("profile", f"https://www.tiktok.com/@{user}", user)
    raise ValueError(f"Link de TikTok no reconocido (se espera video, foto o perfil): {raw}")


def resolve_redirect(url: str, timeout: float = 20.0) -> str:
    request = urllib.request.Request(url, headers={"User-Agent": USER_AGENT})
    with urllib.request.urlopen(request, timeout=timeout) as response:
        return response.geturl()


def to_lima_iso(epoch: Any) -> str:
    try:
        value = int(epoch)
    except (TypeError, ValueError):
        return ""
    if value <= 0:
        return ""
    return datetime.fromtimestamp(value, LIMA_TZ).isoformat()


def _int(value: Any) -> int | None:
    try:
        return int(value)
    except (TypeError, ValueError):
        return None


class TikTokClient:
    """Cliente HTTP mínimo con cookies anónimas, reintentos y pausas corteses."""

    def __init__(self, *, timeout: float = 30.0, retries: int = 3, delay: float = 0.35,
                 verbose: bool = False, opener: Any = None):
        self.timeout = timeout
        self.retries = retries
        self.delay = delay
        self.verbose = verbose
        self.opener = opener or urllib.request.build_opener(
            urllib.request.HTTPCookieProcessor(http.cookiejar.CookieJar())
        )
        self.headers = {
            "User-Agent": USER_AGENT,
            "Referer": "https://www.tiktok.com/",
            "Accept-Language": "es-PE,es;q=0.9,en;q=0.8",
        }

    # -- HTTP ------------------------------------------------------------
    def get_text(self, url: str) -> str:
        last: Exception | None = None
        for attempt in range(self.retries):
            try:
                request = urllib.request.Request(url, headers=self.headers)
                with self.opener.open(request, timeout=self.timeout) as response:
                    return response.read().decode("utf-8", "replace")
            except (urllib.error.URLError, TimeoutError, ConnectionError) as exc:
                last = exc
                time.sleep(1.0 + attempt * 1.5)
        raise RuntimeError(f"Fallo de red con TikTok: {last}")

    def get_json(self, url: str) -> dict[str, Any]:
        text = ""
        for attempt in range(self.retries):
            text = self.get_text(url)
            if text.strip():
                try:
                    return json.loads(text)
                except json.JSONDecodeError:
                    pass
            time.sleep(1.0 + attempt * 1.5)
        raise RuntimeError(f"TikTok devolvió una respuesta vacía o no JSON ({len(text)} bytes)")

    # -- Página del video -------------------------------------------------
    def fetch_item(self, url: str) -> dict[str, Any] | None:
        """Devuelve ``itemStruct`` de la página pública, o None si no está disponible."""
        html = self.get_text(url)
        return extract_item_struct(html)

    # -- Comentarios ------------------------------------------------------
    def fetch_comments(self, item_id: str, *, max_comments: int = 0, with_replies: bool = True,
                       workers: int = 4, progress: Callable[[str], None] | None = None) -> dict[str, Any]:
        """Todos los comentarios de primer nivel y sus respuestas (crudos, normalizados)."""
        comments: list[dict[str, Any]] = []
        seen: set[str] = set()
        total_reported: int | None = None
        passes = 0
        # La API pagina por ranking y a veces devuelve páginas cortas o repetidas;
        # se repite la paginación (con otro tamaño de página) y se unen los resultados
        # mientras sigan apareciendo comentarios nuevos.
        for count in (50, 20, 30):
            passes += 1
            before = len(comments)
            cursor = 0
            pages = 0
            while True:
                data = self.get_json(
                    f"https://www.tiktok.com/api/comment/list/?aid=1988&count={count}"
                    f"&aweme_id={item_id}&cursor={cursor}"
                )
                pages += 1
                if total_reported is None:
                    total_reported = _int(data.get("total"))
                for raw in data.get("comments") or []:
                    cid = str(raw.get("cid") or "")
                    if cid and cid not in seen:
                        seen.add(cid)
                        comments.append(normalize_comment(raw))
                if progress:
                    progress(f"comentarios: {len(comments)} de primer nivel (TikTok reporta {total_reported or '?'} en total)")
                if not data.get("has_more") or (max_comments and len(comments) >= max_comments):
                    break
                next_cursor = _int(data.get("cursor"))
                if next_cursor is None or next_cursor == cursor or pages > 400:
                    break
                cursor = next_cursor
                time.sleep(self.delay)
            covered = len(comments) + sum(c.get("reply_total") or 0 for c in comments)
            if (max_comments and len(comments) >= max_comments) or not total_reported \
                    or covered >= total_reported or (passes > 1 and len(comments) == before):
                break
        if max_comments:
            comments = comments[:max_comments]

        reply_errors: list[str] = []
        if with_replies:
            pending = [c for c in comments if (c.get("reply_total") or 0) > 0]

            def load(comment: dict[str, Any]) -> None:
                try:
                    comment["replies"] = self.fetch_replies(item_id, comment["cid"])
                except Exception as exc:  # una hebra fallida no invalida el resto
                    reply_errors.append(f"{comment['cid']}: {exc}")

            with ThreadPoolExecutor(max_workers=max(1, workers)) as pool:
                list(pool.map(load, pending))
        return {
            "item_id": item_id,
            "total_reported": total_reported,
            "comments": comments,
            "passes": passes,
            "reply_errors": reply_errors,
        }

    def fetch_replies(self, item_id: str, comment_id: str) -> list[dict[str, Any]]:
        replies: list[dict[str, Any]] = []
        seen: set[str] = set()
        cursor = 0
        for _ in range(200):
            data = self.get_json(
                "https://www.tiktok.com/api/comment/list/reply/?aid=1988&count=50"
                f"&item_id={item_id}&comment_id={comment_id}&cursor={cursor}"
            )
            for raw in data.get("comments") or []:
                cid = str(raw.get("cid") or "")
                if cid and cid not in seen:
                    seen.add(cid)
                    replies.append(normalize_comment(raw))
            next_cursor = _int(data.get("cursor"))
            if not data.get("has_more") or next_cursor is None or next_cursor == cursor:
                break
            cursor = next_cursor
            time.sleep(self.delay)
        return replies


def extract_item_struct(html: str) -> dict[str, Any] | None:
    match = _REHYDRATION_RE.search(html or "")
    if not match:
        return None
    try:
        scope = json.loads(match.group(1)).get("__DEFAULT_SCOPE__", {})
    except json.JSONDecodeError:
        return None
    detail = scope.get("webapp.video-detail") or {}
    item = (detail.get("itemInfo") or {}).get("itemStruct")
    return item if isinstance(item, dict) and item.get("id") else None


def normalize_comment(raw: dict[str, Any]) -> dict[str, Any]:
    user = raw.get("user") or {}
    reply_to = raw.get("reply_to_reply_id")
    return {
        "cid": str(raw.get("cid") or ""),
        "text": raw.get("text") or "",
        "create_time": _int(raw.get("create_time")),
        "date": to_lima_iso(raw.get("create_time")),
        "likes": _int(raw.get("digg_count")) or 0,
        "reply_total": _int(raw.get("reply_comment_total")) or 0,
        "user": {
            "uid": str(user.get("uid") or ""),
            "username": user.get("unique_id") or "",
            "nickname": user.get("nickname") or "",
        },
        "reply_to_reply_id": str(reply_to) if reply_to not in (None, "", "0", 0) else "",
        "liked_by_creator": bool(raw.get("is_author_digged")),
        "pinned_by_creator": bool(raw.get("author_pin")) or bool(raw.get("stick_position")),
        "language": raw.get("comment_language") or "",
        "image": bool(raw.get("image_list")),
        "mentions": [
            x.get("user_id") or x.get("sec_uid") for x in (raw.get("text_extra") or [])
            if isinstance(x, dict) and (x.get("user_id") or x.get("sec_uid"))
        ],
        "replies": [],
    }


def list_profile_videos(username: str, *, scan: int = 30, verbose: bool = False) -> list[dict[str, Any]]:
    """Últimos *scan* videos de un perfil público con sus vistas (vía yt-dlp)."""
    from transcriptex.dependency_manager import ensure_yt_dlp
    ensure_yt_dlp()
    import yt_dlp

    opts = {
        "quiet": not verbose, "no_warnings": not verbose, "extract_flat": True,
        "playlistend": max(1, scan), "skip_download": True,
    }
    with yt_dlp.YoutubeDL(opts) as ydl:
        info = ydl.extract_info(f"https://www.tiktok.com/@{username}", download=False) or {}
    videos = []
    for entry in info.get("entries") or []:
        if not entry or not entry.get("id"):
            continue
        videos.append({
            "id": str(entry["id"]),
            "url": entry.get("url") or f"https://www.tiktok.com/@{username}/video/{entry['id']}",
            "views": entry.get("view_count"),
            "likes": entry.get("like_count"),
            "comments": entry.get("comment_count"),
            "date": to_lima_iso(entry.get("timestamp")),
            "description": entry.get("description") or entry.get("title") or "",
        })
    return videos


def pick_top_videos(videos: list[dict[str, Any]], top: int) -> list[dict[str, Any]]:
    ranked = sorted(videos, key=lambda v: v.get("views") or 0, reverse=True)
    return ranked[: max(1, top)]


def log(message: str) -> None:
    print(f"  [tiktok] {message}", file=sys.stderr, flush=True)
