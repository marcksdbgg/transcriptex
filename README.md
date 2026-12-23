# transcriptex

**Transcribe y analiza videos y audio en tu propia máquina, con un solo binario.**
Pásale cualquier link o archivo y te devuelve una carpeta ordenada con:
- metadatos;
- transcripción en TXT, SRT, VTT y JSON;
- cuadros clave con el texto en pantalla (OCR);
- comentarios en árbol;
- un resumen listo para leer.

Para Linux, Windows y macOS. Sin clave de API, sin iniciar sesión y sin Python.

```bash
transcriptex "https://www.youtube.com/watch?v=ID"          # video de YouTube (o Short, playlist, Instagram, X…)
transcriptex "https://www.tiktok.com/@cuenta/video/123"    # TikTok con comentarios e intención de compra
transcriptex "https://www.youtube.com/@canal"              # todos los videos de un canal
transcriptex reunion.mp4                                   # archivo local → texto
transcriptex realtime --language es --output reunion.txt   # en vivo (reuniones, clases)
```

**Versión:** 1.1.0 · **Repositorio:** <https://github.com/marcksdbgg/transcriptex> · [Cambios](CHANGELOG.md)

---

## Instalación

```bash
# Linux / macOS
curl -fsSL https://github.com/marcksdbgg/transcriptex/releases/latest/download/install.sh | sh
```

```powershell
# Windows (PowerShell)
irm https://github.com/marcksdbgg/transcriptex/releases/latest/download/install.ps1 | iex
```

El instalador elige la variante para tu equipo, verifica el SHA-256 y prepara el modelo y las herramientas (`transcriptex setup`). Las herramientas (yt-dlp, ffmpeg) y los modelos se descargan solos, cada uno con su versión registrada: no dependes de lo que tenga instalado el sistema.

| Variante | Equipo | Requisitos | 60 s de video |
|---|---|---|---|
| `cuda` | NVIDIA en Linux | Driver + runtime CUDA 12 | ~3 s |
| `vulkan` | Cualquier GPU en Linux | Driver de la GPU | ~5–10 s |
| `metal` | Mac (Apple Silicon / Intel) | — | rápido |
| `cpu` | Cualquier equipo (Windows hoy usa esta) | CPU con AVX2 (2013+) | ~45–55 s |

Detalles, variables del instalador y compilación desde el código: [docs/inicio.md](docs/inicio.md).

## Herramientas

| Comando | Qué hace | Guía |
|---|---|---|
| *(cualquier link o archivo)* | Elige solo el comando adecuado | [docs/enlaces.md](docs/enlaces.md) |
| `video` | Cualquier link de video (YouTube, Shorts, playlists, Instagram, X…): carpeta con `metadata.json`, `transcripcion.txt/.srt/.vtt/.json`, `texto.txt`, miniatura, cuadros con OCR, comentarios, `RESUMEN.md` | [docs/video.md](docs/video.md) |
| `tiktok` | Videos, carruseles y perfiles de TikTok: lo anterior más el texto oficial en pantalla y el resumen de qué preguntan los clientes (precio, catálogo, mínimo, envío, dirección, WhatsApp) y qué quedó sin respuesta | [docs/tiktok.md](docs/tiktok.md) |
| `transcribe` | Solo el texto de archivos o URLs, en TXT, SRT, VTT o JSON | [docs/transcribe.md](docs/transcribe.md) |
| `run` · `asr` · `scan` · `audit` · `search` | Canales completos de YouTube: subtítulos por playlist, Whisper para los que no tienen, conciliación, auditoría y búsqueda | [docs/youtube-canales.md](docs/youtube-canales.md) |
| `realtime` | En vivo: audio del sistema y micrófono, con aislamiento por aplicación en Linux y pasada final sobre la grabación completa | [docs/realtime.md](docs/realtime.md) |
| `config` | Valores por defecto persistentes (idioma, modelo, carpetas de salida…) | [docs/configuracion.md](docs/configuracion.md) |
| `cookies` | Cookies de YouTube para contenido restringido | [docs/configuracion.md](docs/configuracion.md#cookies-de-youtube) |
| `doctor` · `setup` | Diagnóstico (versiones, GPU, herramientas, modelos) y descargas anticipadas | [docs/configuracion.md](docs/configuracion.md) |

Referencia completa de opciones: [docs/cli.md](docs/cli.md) · Problemas frecuentes: [docs/troubleshooting.md](docs/troubleshooting.md) · Índice de la documentación: [docs/README.md](docs/README.md)

## Pensado para agentes

- Todos los comandos de reporte aceptan `--json`: stdout lleva un único documento JSON con rutas absolutas, y el progreso va a stderr.
- Códigos de salida estables: 0 OK, 1 error, 2 con avisos, 130 interrumpido.
- Configuración por archivo o por variables `TRANSCRIPTEX_*`.
- Incluye la skill de Claude Code, los agentes `media-analyst` y `tiktok-analyst`, y la skill de Codex.

Guía: [docs/agentes.md](docs/agentes.md).

```bash
transcriptex video "https://youtu.be/ID" --json | jq '.report.results[0] | {summary_md, plain_text, transcript_source}'
```

## Ejemplo de salida (`video`)

```
output/videos/youtube/Canal/2026-06-29_ID/
├── RESUMEN.md            ← empieza por aquí
├── analisis.json         ← todo junto, para programas
├── metadata.json
├── texto.txt             ← prosa limpia
├── transcripcion.txt     ← [MM:SS.s] por frase
├── transcripcion.srt / .vtt / .json
├── miniatura.jpg
├── frames/frame_01_0000.00s.jpg … contact_sheet.jpg
├── frames.json
├── comentarios.json / comentarios.md
└── (audio.m4a / video.mp4 con --save-media)
```

## Cómo está hecho

Rust, con estos componentes:
- **Transcripción:** whisper.cpp con VAD Silero (CUDA, Vulkan, Metal o CPU).
- **OCR:** [ocrs](https://github.com/robertknight/ocrs), local.
- **Descargas:** yt-dlp autónomo y gestionado.
- **Audio y cuadros:** ffmpeg.
- **Captura en vivo:** PipeWire/PulseAudio en Linux y cpal en Windows y macOS.

Mapa del código: [AGENTS.md](AGENTS.md). Desarrollo: `cargo test`, `cargo build --release --features cuda`. Publicar una versión: [docs/RELEASING.md](docs/RELEASING.md).

La versión Python anterior (0.1) se conserva en `transcriptex/` solo como referencia.

La fuente DejaVu (usada en las hojas de contacto) va incluida con su licencia en `assets/fonts/`.
