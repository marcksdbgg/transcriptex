"""
keyframes.py — Cuadros clave con más información de un video, y OCR local.

Estrategia (rápida, sin GPU y sin navegador):

1. Muestrea el video a ``sample_fps`` (por defecto 2 cuadros/s) guardando una
   miniatura en gris para comparar y el cuadro completo comprimido en JPEG.
2. Marca candidatos cuando la imagen cambia respecto del último candidato
   (cambio de escena o de texto superpuesto) o cuando pasa ``max_gap`` segundos;
   de cada cambio toma el cuadro más nítido de una ventana corta.
3. Lee el texto en pantalla de cada candidato con RapidOCR (ONNX, local).
4. Puntúa por cantidad de texto, más bonificación por precios, teléfonos y
   códigos, y elige con codicia los mejores, descartando los casi iguales
   (imagen parecida *y* texto parecido).
5. Guarda los cuadros sueltos y una hoja de contacto con segundo y texto.
"""
from __future__ import annotations

import re
import sys
import unicodedata
from dataclasses import dataclass, field
from difflib import SequenceMatcher
from pathlib import Path
from statistics import median
from typing import Any, Iterable

PRICE_RE = re.compile(
    r"(?:s/\.?\s?\d[\d.,]*|\$\s?\d[\d.,]*|\d[\d.,]*\s?(?:soles|sol|usd|d[oó]lares)\b"
    r"|x\s?(?:caja|cajon|cajón|docena|doc|ciento|millar|unidad|und|uni|pieza|pza)s?\b(?:\s?de\s?\d+)?"
    r"|(?:caja|docena|ciento|paquete|bolsa|cajón|cajon)\s?(?:de|x)\s?\d+)",
    re.I,
)
PHONE_RE = re.compile(r"(?:\+?51[\s-]?)?9\d{2}[\s-]?\d{3}[\s-]?\d{3}\b")
# Un código debe llevar al menos un dígito (evita "REFERENCIAL", "MODELOS", etc.).
CODE_RE = re.compile(r"\b(?:c[oó]d(?:igo)?|cod|ref|item|art|mod(?:elo)?|sku)\b\.?\s?[:#-]?\s?(?=[A-Z-]*\d)[A-Z0-9-]{2,}\b", re.I)
RUC_RE = re.compile(r"\bRUC\s?:?\s?(\d{11})\b", re.I)


@dataclass
class Sample:
    t: float
    jpg: bytes
    thumb: Any            # numpy float32 (gris, 32x56)
    dhash: int
    sharpness: float
    brightness: float


@dataclass
class Frame:
    t: float
    jpg: bytes
    dhash: int
    sharpness: float
    reason: str
    ocr_lines: list[dict[str, Any]] = field(default_factory=list)
    score: float = 0.0

    @property
    def text(self) -> str:
        return " | ".join(line["text"] for line in self.ocr_lines)


# ---------------------------------------------------------------------------
# Utilidades puras (probadas en tests sin dependencias pesadas)
# ---------------------------------------------------------------------------

def normalize_text(value: str) -> str:
    value = unicodedata.normalize("NFKD", value or "")
    value = "".join(ch for ch in value if not unicodedata.combining(ch))
    return re.sub(r"[^a-z0-9/$]+", " ", value.lower()).strip()


def text_similarity(a: str, b: str) -> float:
    na, nb = normalize_text(a).replace(" ", ""), normalize_text(b).replace(" ", "")
    if not na and not nb:
        return 1.0
    if not na or not nb:
        return 0.0
    return SequenceMatcher(None, na, nb, autojunk=False).ratio()


def hamming(a: int, b: int) -> int:
    return bin(a ^ b).count("1")


def join_ocr_chars(text: str, chars: list[str], boxes: list[Any], pitch_ratio: float = 1.3) -> str:
    """Reinserta espacios que el modelo de OCR omite.

    Usa la distancia entre centros de letras consecutivas: un salto mucho
    mayor que el paso típico de la línea indica un espacio.
    """
    if not chars or not boxes or len(chars) != len(boxes) or len(chars) < 4:
        return text
    centers = []
    for box in boxes:
        xs = [float(p[0]) for p in box]
        centers.append((min(xs) + max(xs)) / 2)
    pitches = [centers[i] - centers[i - 1] for i in range(1, len(centers))
               if chars[i] != " " and chars[i - 1] != " "]
    pitches = [p for p in pitches if p > 0]
    if len(pitches) < 3:
        return text
    typical = median(pitches)
    out = [chars[0]]
    for i in range(1, len(chars)):
        pitch = centers[i] - centers[i - 1]
        if chars[i] != " " and out[-1] != " " and pitch > pitch_ratio * typical:
            out.append(" ")
        out.append(chars[i])
    return re.sub(r"\s+", " ", "".join(out)).strip()


def info_score(lines: list[dict[str, Any]]) -> float:
    text = " ".join(line["text"] for line in lines)
    base = sum(min(len(line["text"]), 60) * float(line.get("confidence", 1.0)) for line in lines)
    bonus = 40 * len(PRICE_RE.findall(text)) + 40 * len(PHONE_RE.findall(text))
    bonus += 25 * len(CODE_RE.findall(text)) + 25 * len(RUC_RE.findall(text))
    return round(min(base, 400) + min(bonus, 200), 2)


def select_frames(candidates: list[Frame], max_frames: int, *, image_dup: int = 6,
                  image_close: int = 12, text_dup: float = 0.8) -> list[Frame]:
    """Elige los cuadros más informativos sin duplicados casi iguales; devuelve en orden de tiempo."""
    if not candidates:
        return []
    chosen: list[Frame] = [candidates[0]]  # el primer cuadro da contexto (portada)
    for frame in sorted(candidates[1:], key=lambda f: (-f.score, f.t)):
        if len(chosen) >= max_frames:
            break
        duplicate = False
        for kept in chosen:
            distance = hamming(frame.dhash, kept.dhash)
            if distance <= image_dup:
                duplicate = True
            elif distance <= image_close and text_similarity(frame.text, kept.text) >= text_dup:
                duplicate = True
            if duplicate:
                break
        if not duplicate:
            chosen.append(frame)
    return sorted(chosen, key=lambda f: f.t)


def consolidate_text(frames: Iterable[Frame], threshold: float = 0.85) -> list[dict[str, Any]]:
    """Líneas de texto en pantalla únicas, con el primer segundo en que aparecen."""
    unique: list[dict[str, Any]] = []
    for frame in sorted(frames, key=lambda f: f.t):
        for line in frame.ocr_lines:
            text = line["text"].strip()
            if len(normalize_text(text)) < 2:
                continue
            match = next((u for u in unique if text_similarity(u["text"], text) >= threshold), None)
            if match is None:
                unique.append({"text": text, "first_seen_s": round(frame.t, 2), "seen_in": 1})
            else:
                match["seen_in"] += 1
                if len(text) > len(match["text"]) and line.get("confidence", 0) >= 0.9:
                    match["text"] = text
    return unique


def detect_entities(text: str) -> dict[str, list[str]]:
    """Precios, teléfonos, códigos y RUC encontrados en un texto libre."""
    def uniq(values: Iterable[str]) -> list[str]:
        seen: dict[str, str] = {}
        for value in values:
            value = re.sub(r"\s+", " ", value).strip(" .,:;")
            key = normalize_text(value).replace(" ", "")
            if value and key not in seen:
                seen[key] = value
        return list(seen.values())

    return {
        "precios": uniq(m.group(0) for m in PRICE_RE.finditer(text or "")),
        "telefonos": uniq(re.sub(r"[\s-]", "", m.group(0)) for m in PHONE_RE.finditer(text or "")),
        "codigos": uniq(m.group(0) for m in CODE_RE.finditer(text or "")),
        "ruc": uniq(m.group(1) for m in RUC_RE.finditer(text or "")),
    }


def format_ts(seconds: float) -> str:
    minutes, secs = divmod(max(0.0, seconds), 60)
    return f"{int(minutes):02d}:{secs:04.1f}"


# ---------------------------------------------------------------------------
# Muestreo de video (OpenCV)
# ---------------------------------------------------------------------------

def _thumb_and_hash(gray):
    import cv2
    import numpy as np
    small = cv2.resize(gray, (32, 56), interpolation=cv2.INTER_AREA).astype(np.float32)
    dh = cv2.resize(gray, (9, 8), interpolation=cv2.INTER_AREA)
    bits = (dh[:, 1:] > dh[:, :-1]).flatten()
    value = 0
    for bit in bits:
        value = (value << 1) | int(bit)
    return small, value


def sample_video(path: str | Path, *, sample_fps: float = 2.0, max_samples: int = 360,
                 max_side: int = 1280) -> tuple[list[Sample], float]:
    import cv2
    capture = cv2.VideoCapture(str(path))
    if not capture.isOpened():
        raise RuntimeError(f"OpenCV no pudo abrir el video: {path}")
    fps = capture.get(cv2.CAP_PROP_FPS) or 30.0
    count = capture.get(cv2.CAP_PROP_FRAME_COUNT) or 0
    duration = count / fps if count and fps else 0.0
    step = 1.0 / sample_fps
    if duration and duration * sample_fps > max_samples:
        step = duration / max_samples
    samples: list[Sample] = []
    next_t = 0.0
    index = 0
    while True:
        if not capture.grab():
            break
        t = index / fps
        index += 1
        if t + 1e-6 < next_t:
            continue
        ok, frame = capture.retrieve()
        if not ok:
            continue
        next_t += step
        height, width = frame.shape[:2]
        if max(height, width) > max_side:
            scale = max_side / max(height, width)
            frame = cv2.resize(frame, (int(width * scale), int(height * scale)), interpolation=cv2.INTER_AREA)
        gray = cv2.cvtColor(frame, cv2.COLOR_BGR2GRAY)
        thumb, dhash = _thumb_and_hash(gray)
        ok, buffer = cv2.imencode(".jpg", frame, [cv2.IMWRITE_JPEG_QUALITY, 92])
        if not ok:
            continue
        samples.append(Sample(
            t=round(t, 3), jpg=buffer.tobytes(), thumb=thumb, dhash=dhash,
            sharpness=float(cv2.Laplacian(gray, cv2.CV_64F).var()),
            brightness=float(gray.mean()),
        ))
    capture.release()
    if not duration and samples:
        duration = samples[-1].t
    return samples, duration


def pick_candidates(samples: list[Sample], *, change_threshold: float = 20.0, max_gap: float = 6.0,
                    min_spacing: float = 1.5, window: int = 2, max_candidates: int = 24) -> list[Frame]:
    """Candidatos en cambios de escena/texto y, como mínimo, cada *max_gap* segundos."""
    import numpy as np
    usable = [s for s in samples if s.brightness > 10] or samples
    if not usable:
        return []
    candidates: list[Frame] = []
    first = max(usable[: window + 1], key=lambda s: s.sharpness)
    candidates.append(Frame(first.t, first.jpg, first.dhash, first.sharpness, "inicio"))
    anchor = first
    i = usable.index(first) + 1
    while i < len(usable):
        sample = usable[i]
        change = float(np.abs(sample.thumb - anchor.thumb).mean())
        reason = ""
        if sample.t - anchor.t < min_spacing:
            i += 1
            continue
        if change > change_threshold:
            reason = "cambio de escena"
        elif sample.t - anchor.t >= max_gap and change > change_threshold / 3:
            reason = "cambio gradual"
        elif sample.t - anchor.t >= max_gap * 2:
            reason = "intervalo"
        if not reason:
            i += 1
            continue
        best = max(usable[i: i + window + 1], key=lambda s: s.sharpness)
        # Volver a una toma ya vista (misma imagen) no aporta: no se repite el OCR.
        if all(hamming(best.dhash, c.dhash) > 4 for c in candidates):
            candidates.append(Frame(best.t, best.jpg, best.dhash, best.sharpness, reason))
        anchor = best
        i = usable.index(best) + 1
    if len(candidates) > max_candidates:
        stride = len(candidates) / max_candidates
        candidates = [candidates[int(k * stride)] for k in range(max_candidates)]
    return candidates


# ---------------------------------------------------------------------------
# OCR (RapidOCR / ONNX Runtime, local)
# ---------------------------------------------------------------------------

class OCREngine:
    def __init__(self, min_confidence: float = 0.6):
        from transcriptex.dependency_manager import ensure_keyframe_deps
        ensure_keyframe_deps()
        from rapidocr_onnxruntime import RapidOCR
        self.engine = RapidOCR()
        self.min_confidence = min_confidence

    def read(self, image: bytes | str | Path, ignore: Iterable[str] = ()) -> list[dict[str, Any]]:
        import cv2
        import numpy as np
        if isinstance(image, (bytes, bytearray)):
            image = cv2.imdecode(np.frombuffer(image, np.uint8), cv2.IMREAD_COLOR)
        else:
            image = cv2.imread(str(image))
        if image is None:
            return []
        result, _ = self.engine(image, return_word_box=True)
        ignored = {normalize_text(x).replace(" ", "") for x in ignore if x}
        lines = []
        for item in result or []:
            box, text, confidence = item[0], str(item[1]), float(item[2])
            if len(item) >= 5 and isinstance(item[3], list) and isinstance(item[4], list):
                text = join_ocr_chars(text, item[4], item[3])
            key = normalize_text(text).replace(" ", "")
            if confidence < self.min_confidence or len(key) < 2 or key in ignored:
                continue
            ys = [float(p[1]) for p in box]
            xs = [float(p[0]) for p in box]
            lines.append({
                "text": text, "confidence": round(confidence, 3),
                "box": [round(min(xs)), round(min(ys)), round(max(xs)), round(max(ys))],
            })
        lines.sort(key=lambda l: (l["box"][1], l["box"][0]))
        return lines


# ---------------------------------------------------------------------------
# Salidas: cuadros sueltos y hoja de contacto
# ---------------------------------------------------------------------------

def _font(size: int):
    from PIL import ImageFont
    for path in ("/usr/share/fonts/TTF/DejaVuSans.ttf", "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
                 "/usr/share/fonts/dejavu/DejaVuSans.ttf", "C:/Windows/Fonts/arial.ttf",
                 "/System/Library/Fonts/Supplemental/Arial.ttf"):
        try:
            return ImageFont.truetype(path, size)
        except OSError:
            continue
    try:
        return ImageFont.load_default(size=size)
    except TypeError:
        return ImageFont.load_default()


def save_frames(frames: list[Frame], directory: Path) -> list[dict[str, Any]]:
    directory.mkdir(parents=True, exist_ok=True)
    saved = []
    for number, frame in enumerate(frames, start=1):
        name = f"frame_{number:02d}_{frame.t:07.2f}s.jpg"
        (directory / name).write_bytes(frame.jpg)
        saved.append({
            "index": number, "time_s": round(frame.t, 2), "timestamp": format_ts(frame.t),
            "file": f"{directory.name}/{name}", "reason": frame.reason, "score": frame.score,
            "ocr_text": frame.text, "ocr_lines": frame.ocr_lines,
            "entities": detect_entities(frame.text),
        })
    return saved


def contact_sheet(frames: list[Frame], path: Path, *, title: str = "", columns: int = 0,
                  thumb_width: int = 300) -> Path | None:
    if not frames:
        return None
    import io
    import textwrap
    from PIL import Image, ImageDraw
    columns = columns or (3 if len(frames) <= 6 else 4)
    images = [Image.open(io.BytesIO(f.jpg)).convert("RGB") for f in frames]
    ratio = max(im.height / im.width for im in images)
    thumb_height = int(thumb_width * ratio)
    caption_height = 74
    header = 44 if title else 0
    rows = (len(frames) + columns - 1) // columns
    pad = 8
    sheet = Image.new("RGB", (columns * (thumb_width + pad) + pad,
                              header + rows * (thumb_height + caption_height + pad) + pad), (24, 24, 28))
    draw = ImageDraw.Draw(sheet)
    font_title, font_label, font_text = _font(22), _font(17), _font(13)
    if title:
        draw.text((pad, 10), title[:110], fill=(240, 240, 240), font=font_title)
    for number, (frame, image) in enumerate(zip(frames, images)):
        row, col = divmod(number, columns)
        x = pad + col * (thumb_width + pad)
        y = header + pad + row * (thumb_height + caption_height + pad)
        thumb = image.copy()
        thumb.thumbnail((thumb_width, thumb_height))
        sheet.paste(thumb, (x + (thumb_width - thumb.width) // 2, y))
        cy = y + thumb_height + 4
        draw.text((x, cy), f"#{number + 1}  {format_ts(frame.t)}", fill=(255, 214, 102), font=font_label)
        snippet = textwrap.wrap(frame.text.replace(" | ", " · "), width=40)[:3]
        for k, line in enumerate(snippet):
            draw.text((x, cy + 22 + k * 16), line, fill=(220, 220, 220), font=font_text)
    path.parent.mkdir(parents=True, exist_ok=True)
    sheet.save(path, quality=88)
    return path


def extract_keyframes(video: str | Path, *, max_frames: int = 12, sample_fps: float = 2.0,
                      ocr: OCREngine | None = None, ignore_text: Iterable[str] = (),
                      verbose: bool = False) -> tuple[list[Frame], dict[str, Any]]:
    """Muestrea, elige candidatos, aplica OCR y devuelve los cuadros finales."""
    from transcriptex.dependency_manager import ensure_keyframe_deps
    ensure_keyframe_deps()
    samples, duration = sample_video(video, sample_fps=sample_fps)
    candidates = pick_candidates(samples, max_candidates=max(16, max_frames * 2))
    engine = ocr or OCREngine()
    for frame in candidates:
        frame.ocr_lines = engine.read(frame.jpg, ignore=ignore_text)
        frame.score = round(info_score(frame.ocr_lines) + min(frame.sharpness, 2000) / 100, 2)
    chosen = select_frames(candidates, max_frames)
    if verbose:
        print(f"  [frames] {len(samples)} muestras → {len(candidates)} candidatos → {len(chosen)} cuadros",
              file=sys.stderr)
    stats = {"duration_s": round(duration, 2), "samples": len(samples),
             "candidates": len(candidates), "selected": len(chosen), "sample_fps": sample_fps}
    return chosen, stats


def frames_from_images(images: list[tuple[str, bytes]], *, ocr: OCREngine | None = None,
                       ignore_text: Iterable[str] = ()) -> list[Frame]:
    """Carrusel de fotos: cada foto es un 'cuadro' (t = posición de la foto)."""
    from transcriptex.dependency_manager import ensure_keyframe_deps
    ensure_keyframe_deps()
    import cv2
    import numpy as np
    engine = ocr or OCREngine()
    frames = []
    for number, (_, data) in enumerate(images):
        image = cv2.imdecode(np.frombuffer(data, np.uint8), cv2.IMREAD_COLOR)
        if image is None:
            continue
        ok, buffer = cv2.imencode(".jpg", image, [cv2.IMWRITE_JPEG_QUALITY, 92])
        gray = cv2.cvtColor(image, cv2.COLOR_BGR2GRAY)
        _, dhash = _thumb_and_hash(gray)
        frame = Frame(float(number), buffer.tobytes(), dhash, 0.0, f"foto {number + 1}")
        frame.ocr_lines = engine.read(frame.jpg, ignore=ignore_text)
        frame.score = info_score(frame.ocr_lines)
        frames.append(frame)
    return frames
