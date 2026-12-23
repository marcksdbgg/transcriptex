# Cambios

## 1.1.0 — 2026-12-22

### Nuevo
- **`video`:** análisis completo de cualquier link compatible con yt-dlp (YouTube, Shorts, playlists, Instagram, X, …). Entrega `metadata.json`, `transcripcion.txt/.srt/.vtt/.json`, `texto.txt`, miniatura, cuadros clave con OCR y hoja de contacto, comentarios en árbol, `RESUMEN.md`, `analisis.json` e `indice.md`.
  - Subtítulos primero y ASR local si no hay (`--source`).
  - Cuadros automáticos en videos de hasta 15 min (`--frames`), con frecuencia de muestreo adaptativa.
  - Comentarios (`--max-comments`) y playlists (`--limit`).
  - `--save-media` para guardar el audio o el video.
- **Enrutamiento automático:** `transcriptex <link o archivo>` elige `tiktok`, `run` (canales de YouTube), `video` (cualquier otro link) o `transcribe` (archivos locales).
- **`config`** (`init`, `show`, `keys`, `get`, `set`, `unset`, `path`) y variables `TRANSCRIPTEX_*` para idioma, modelo, dispositivo, carpetas de salida, cookies, cuadros y comentarios. Precedencia: flag > variable > `config.toml` > defecto.
- **Documentación por herramienta** en `docs/`: inicio, enlaces, video, tiktok, transcribe, canales de YouTube, realtime, configuración, agentes.
- Agente de Claude `media-analyst` para cualquier link de video; skill de Claude y de Codex reescritas.

### Corregido
- Los subtítulos automáticos «rodantes» de YouTube ya no repiten cada línea (afecta a `transcribe` y `video`).
- `asr --device auto` (y la variable `TRANSCRIPTEX_DEVICE=auto`) ya no falla.
- Se quitó la licencia MIT del `Cargo.toml`, que se había puesto sin decisión del autor; el crate queda `publish = false`.

## 1.0.1 — 2026-12-21

- **Corrección importante:** los binarios de 1.0.0 se compilaron con `-march=native` en los runners de GitHub, y en CPUs sin AVX-512 (por ejemplo AMD Ryzen 5000) terminaban con «instrucción ilegal» al transcribir.
  Ahora se compilan con una base portable: AVX2/FMA en x86_64 (Intel Haswell 2013+ y AMD Zen) y NEON en ARM.
- Publicación: se agrega la variante Vulkan para Linux.
  Las variantes GPU de Windows (CUDA y Vulkan) siguen pendientes por incompatibilidades del toolchain de Visual Studio 2026; en Windows se instala la variante CPU.

## 1.0.0 — 2026-12-21

Reescritura completa en Rust: un solo binario autónomo para Linux, Windows y macOS.

### Nuevo
- `tiktok`: análisis completo de videos, carruseles y perfiles sin navegador ni login. Entrega:
  - metadatos;
  - transcripción con tiempos;
  - cuadros clave con OCR y hoja de contacto;
  - comentarios en árbol cronológico, con resumen de intención (precio, catálogo, mínimo, envío, dirección, WhatsApp) y preguntas sin respuesta del creador;
  - `RESUMEN.md`, `analisis.json` e índice.
- `doctor` (diagnóstico) y `setup` (descargas anticipadas, `--update` para yt-dlp).
- Instaladores `install.sh` / `install.ps1` que eligen solos la variante: CUDA, Vulkan, Metal o CPU.
- Herramientas gestionadas con manifest de versiones: yt-dlp oficial verificado por SHA-256 y renovado solo cada 10 días, ffmpeg estático y Deno.
- Segmentos de transcripción partidos en frases usando los tiempos por palabra.

### Cambiado
- El motor ASR pasa de faster-whisper (Python, CTranslate2) a whisper.cpp con VAD Silero integrado. `--batch-size` y `--compute-type` se aceptan pero no tienen efecto.
- `asr`: limita las esperas por rate limit (`--max-rate-limit-waits`) en lugar de esperar para siempre.
- `scan` por URL conserva los estados del índice existente.
- `cookies` exporta con `yt-dlp --cookies-from-browser`, así que Firefox funciona en Linux y macOS.
- `realtime` en Windows y macOS usa el mismo decodificador por pausas que Linux, ya sin descartar idiomas distintos de en/es, y genera también la versión `.final.txt`.
- Las cabeceras VTT (`Kind:`, `Language:`) ya no aparecen en las transcripciones.

### Corregido (también en la versión Python 0.1.1)
- Transcripción local rota por faster-whisper 1.2 + PyAV 16 (`metadata_errors`): se fija `av<16`.
- Librerías CUDA de pip que no se cargaban en Linux: ahora se precargan y, si falla la inferencia en GPU, se pasa a CPU.
- La autoinstalación de dependencias en entornos `uv` (sin pip) ahora usa `uv pip`.
- HE-AAC (TikTok/YouTube) se decodifica con ffmpeg; antes salía audio corrupto y la transcripción alucinaba.
