# transcriptex

Herramienta de línea de comandos para transcribir y analizar contenido de video **en tu propia máquina**:

- **TikTok**: con solo pasar un link entrega metadatos, transcripción con tiempos, cuadros clave con el texto en pantalla (OCR), todos los comentarios en árbol cronológico y un resumen listo para leer.
- **Transcripción local** de archivos y URLs con Whisper (whisper.cpp): GPU NVIDIA (CUDA), cualquier GPU (Vulkan), Apple (Metal) o CPU.
- **Canales de YouTube**: exporta los subtítulos de todos los videos, ordenados por playlist, y transcribe localmente los que no tienen.
- **Captura en vivo** del audio del sistema o del micrófono (reuniones, clases, transmisiones).
- **Auditoría, búsqueda y conciliación** de colecciones de transcripciones.

**Versión:** 1.0.1 (reescrita en Rust) · **Plataformas:** Linux, Windows, macOS · **Sin clave de API ni inicio de sesión.**

> La versión 1.x es un **binario autónomo**: no necesita Python, pip, PyTorch ni faster-whisper. Las herramientas externas que usa (yt-dlp, ffmpeg y, si falta, Deno) y los modelos se descargan solos la primera vez, en una carpeta propia y con su versión registrada. Eso elimina los fallos por versiones de paquetes que tenía la versión Python 0.1 (ver [Versión Python anterior](#versión-python-anterior)).

---

## Contenido

1. [Instalación](#instalación)
2. [Primeros pasos](#primeros-pasos)
3. [Análisis de TikTok](#análisis-de-tiktok)
4. [Transcribir archivos y URLs](#transcribir-archivos-y-urls)
5. [Canales de YouTube](#canales-de-youtube-run-asr-scan-audit-search)
6. [Transcripción en vivo](#transcripción-en-vivo-realtime)
7. [Cookies de YouTube](#cookies-de-youtube)
8. [Uso desde Claude y Codex](#uso-desde-claude-y-codex)
9. [Automatización: --json y códigos de salida](#automatización---json-y-códigos-de-salida)
10. [Versiones, datos y diagnóstico](#versiones-datos-y-diagnóstico)
11. [Compilar desde el código](#compilar-desde-el-código)
12. [Arquitectura](#arquitectura)
13. [Versión Python anterior](#versión-python-anterior)

Más documentación:
- [docs/cli.md](docs/cli.md): referencia completa de todas las opciones.
- [docs/troubleshooting.md](docs/troubleshooting.md): problemas frecuentes.
- [docs/RELEASING.md](docs/RELEASING.md): cómo publicar una versión.
- [CHANGELOG.md](CHANGELOG.md): cambios por versión.

---

## Instalación

### Linux y macOS

```bash
curl -fsSL https://github.com/marcksdbgg/transcriptex/releases/latest/download/install.sh | sh
```

### Windows (PowerShell)

```powershell
irm https://github.com/marcksdbgg/transcriptex/releases/latest/download/install.ps1 | iex
```

El instalador elige la variante según tu equipo, verifica el SHA-256 y comprueba que el binario arranque. Si la variante con GPU no arranca, instala la variante CPU. Al final ejecuta `transcriptex setup` para descargar el modelo y las herramientas.

| Variante | Para quién | Requisitos | Velocidad (60 s de video) |
|---|---|---|---|
| `cuda` | NVIDIA (Linux) | Driver + runtime CUDA 12 (cuBLAS) | ~3 s |
| `vulkan` | Cualquier GPU (NVIDIA, AMD, Intel) en Linux | Solo el driver de la GPU | ~10 s |
| `metal` | Mac (Apple Silicon o Intel) | Nada | rápido |
| `cpu` | Cualquier equipo | Nada | ~45 s (usa el modelo cuantizado) |

En Windows, por ahora, se publica la variante `cpu`; las variantes GPU de Windows están pendientes. Para usar la GPU en Windows hoy, compila desde el código con `--features vulkan` o `--features cuda` (ver [Compilar desde el código](#compilar-desde-el-código)).

Los binarios se compilan con una base portable (AVX2 en x86_64, desde Intel Haswell 2013 y AMD Zen; NEON en ARM).

Para elegir la variante a mano: `TRANSCRIPTEX_VARIANT=vulkan` (o `$env:TRANSCRIPTEX_VARIANT='vulkan'` en Windows). Para una versión concreta: `TRANSCRIPTEX_VERSION=v1.0.0`.

**Solo para `realtime` en Linux:** hacen falta `parec` y `pactl`, que vienen con PulseAudio o PipeWire (`pipewire-pulse`).

---

## Primeros pasos

```bash
transcriptex setup        # descarga yt-dlp, ffmpeg (si no está), el modelo Whisper, VAD y OCR
transcriptex doctor       # muestra versiones, GPU compilada y qué está instalado
transcriptex tiktok "https://www.tiktok.com/@cuenta/video/123"
transcriptex transcribe reunion.mp4 --language es --format srt
```

Sin `setup`, todo se descarga solo la primera vez que se necesita.

---

## Análisis de TikTok

```bash
transcriptex tiktok "https://www.tiktok.com/@cuenta/video/7718543879510838536"
transcriptex "https://www.tiktok.com/@cuenta/video/7718543879510838536"   # atajo: un link de TikTok basta
transcriptex tiktok URL1 URL2 URL3 --json                                   # varios links, un solo modelo
transcriptex tiktok "https://www.tiktok.com/@cuenta" --top 5 --scan 40      # los 5 más vistos de sus 40 últimos
```

Acepta links de video, carruseles de fotos (`/photo/`), perfiles y links cortos (`vm.tiktok.com`, `/t/`), incluso con la arroba de ancho completo (`＠`) que dejan algunas apps.

### Qué entrega por cada video

Carpeta `output/tiktok/@cuenta/AAAA-MM-DD_id/`:

| Archivo | Contenido |
|---|---|
| `RESUMEN.md` | Lectura rápida: números, autor, descripción, precios/teléfonos/códigos detectados, texto en pantalla, cuadros clave, transcripción y resumen de comentarios |
| `analisis.json` | Todo junto, para procesar con otros programas |
| `metadata.json` | Autor (usuario, nombre, seguidores, likes, videos, bio, contactos de la bio), descripción, hashtags, fecha (hora de Lima), duración, vistas, likes, comentarios, compartidos, guardados, música, id, URL y texto oficial en pantalla |
| `transcripcion.txt` / `.srt` / `.json` | Lo que se dice, con tiempos por frase |
| `frames/frame_NN_SSSS.SSs.jpg` | Cuadros clave sueltos (cambios de escena y de texto, sin duplicados casi iguales) |
| `frames/contact_sheet.jpg` | Hoja de contacto con el segundo y el texto OCR de cada cuadro |
| `frames.json` | Por cuadro: segundo, motivo, puntaje, texto OCR con cajas, entidades; más el texto en pantalla consolidado |
| `comentarios.json` | Árbol comentario → respuestas en orden cronológico: autor, fecha, likes, si es del creador, si el creador respondió o dio like, a quién responde cada respuesta, categorías |
| `comentarios.md` | El mismo árbol para leer, marcando preguntas sin respuesta del creador |

Además, `output/tiktok/indice.md` lista todos los videos analizados y, en modo perfil, `@cuenta/perfil.json` guarda los videos revisados con sus vistas.

**Resumen de comentarios** (en `RESUMEN.md` y `comentarios.json` → `summary`): cuántos preguntan **precio**, piden **catálogo**, preguntan por **venta por unidad o mínimo**, **envío a provincia**, **dirección**, **contacto o WhatsApp**, muestran **intención de compra**; cuántas preguntas quedaron **sin respuesta del creador** (con la lista, las de más likes primero); qué responde el creador; comentarios con más likes; actividad por día.

### Cómo lo obtiene (sin navegador y sin login)

- **Metadatos y texto en pantalla:** JSON público de la página del video. TikTok guarda ahí el texto que el creador escribió sobre el video (`stickersOnItem`), que es exacto. El OCR lo complementa con lo que aparece en la imagen: precios en etiquetas, cajas, pantallas de celular.
- **Comentarios:** API web pública de comentarios y de respuestas, paginada por cursor. La API a veces devuelve páginas cortas o repetidas, así que se hacen varias pasadas y se unen los resultados.
- **Video:** yt-dlp gestionado. Los cuadros se toman con ffmpeg, el OCR con [ocrs](https://github.com/robertknight/ocrs) (Rust, local) y la transcripción con whisper.cpp.

Las tres tareas lentas corren en paralelo: comentarios, cuadros con OCR y transcripción. Un video de 1 minuto con 200 comentarios tarda unos 15 s con GPU.

### Qué no se puede obtener

- **Enlace de la bio:** la página de perfil está protegida contra accesos automatizados; transcriptex no la esquiva. Se detectan los teléfonos, URLs y correos escritos en el texto de la bio.
- **Comentarios ocultos o borrados:** TikTok los cuenta en el total pero no los muestra. Por ejemplo, de 212 «comentarios» públicos se obtienen ~182; el resumen muestra ambos números.
- **Carruseles de fotos:** solo tienen música de fondo, así que no se transcriben; cada foto pasa por OCR.
- **Videos privados o con restricción de edad:** no están disponibles sin sesión, y transcriptex no inicia sesión.

Opciones útiles: `--max-frames 12`, `--no-comments`, `--no-frames`, `--no-transcribe`, `--keep-video`, `--language ''` (autodetectar), `--max-comments N`, `--no-replies`.

---

## Transcribir archivos y URLs

```bash
transcriptex transcribe video.mp4                                  # TXT junto al archivo
transcriptex transcribe audio.mp3 --format srt --language es
transcriptex transcribe a.mp4 b.m4a c.wav -o ./transcripciones     # un solo modelo para todos
transcriptex transcribe "https://www.youtube.com/watch?v=ID" --format json --json
transcriptex transcribe "https://www.youtube.com/watch?v=ID" --source subtitles   # nunca usa ASR
```

- Las URLs usan primero los subtítulos existentes (`--source auto`); si no hay, descargan el audio y lo transcriben localmente. `--source asr` fuerza el reconocimiento.
- Formatos: `txt` (párrafos según las pausas), `srt`, `vtt` y `json` (segmentos con `start`, `end` y `text`).
- `--model`: `large-v3-turbo` (por defecto), `large-v3`, `medium`, `small`, `base`, `tiny`, variantes cuantizadas como `large-v3-turbo-q5_0`, o la ruta a un `.bin` de whisper.cpp.
- `--no-vad` desactiva el filtro de silencios (VAD Silero integrado).
- `--batch-size` y `--compute-type` se aceptan por compatibilidad con la versión Python; whisper.cpp no los usa.

---

## Canales de YouTube (`run`, `asr`, `scan`, `audit`, `search`)

```bash
transcriptex run "https://www.youtube.com/@canal" -o ./output                    # subtítulos de todos los videos
transcriptex asr "output/Canal" --language es --include-failed                   # ASR local para los que no tienen
transcriptex scan "output/Canal" --no-interactive                                # qué falta en disco
transcriptex audit "output/Canal"                                                # índice vs archivos
transcriptex search "output/Canal" "palabra clave" --save-csv --export-top 10    # buscar y exportar
```

Estructura de salida (igual que en 0.1, compatible con carpetas existentes):

```
output/<Canal>/
  <Playlist> [PLxxxx]/Título [VIDEOID].txt     # encabezado con metadatos + texto
  Sin_Playlist/...
  _meta/video_index.csv                        # índice central (estado por video)
  _meta/playlists.csv, run_report.json, asr_progress.json, scan_*.json ...
```

Mejoras respecto de 0.1: `asr` ya no reintenta para siempre cuando YouTube limita la velocidad (`--max-rate-limit-waits`); `scan` por URL conserva los estados existentes en vez de reiniciarlos; las cookies de Firefox funcionan también en Linux y macOS; las cabeceras VTT (`Kind:`, `Language:`) ya no se cuelan en el texto.

---

## Transcripción en vivo (`realtime`)

```bash
transcriptex realtime --list-devices
transcriptex realtime --language es --output reunion.txt                          # audio del sistema
transcriptex realtime --language es --source "MONITOR" --monitor-stream 123 \
  --microphone @DEFAULT_SOURCE@ --output reunion.txt                              # app aislada + micrófono (Linux)
```

- Muestra `[Parcial]` en consola y escribe en el TXT solo los segmentos confirmados.
- Al detenerlo con Ctrl+C, vacía la cola, cierra la frase y genera `reunion.final.txt` con una pasada sobre el audio completo (mejor contexto). Los WAV temporales se borran salvo con `--record-audio`.
- **Linux:** PipeWire/PulseAudio (`parec`). `--monitor-stream` aísla una sola aplicación y, si esa app desaparece, la captura falla en lugar de pasar a todo el audio del sistema.
- **Windows:** WASAPI loopback del dispositivo de salida (todo el audio del sistema), más el micrófono opcional.
- **macOS:** captura del micrófono; para el audio del sistema se necesita un dispositivo virtual como BlackHole (`--source BlackHole`).

---

## Cookies de YouTube

Solo hacen falta para videos con restricción de edad, solo para miembros o privados propios.

```bash
transcriptex cookies            # menú: exporta las cookies de tu navegador con yt-dlp
transcriptex cookies --status
transcriptex cookies --remove
```

Las cookies se guardan en la carpeta de configuración del usuario y se usan automáticamente en `run`, `scan` y `transcribe`, o se pasan a mano con `--cookies cookies.txt`. Para analizar TikTok nunca se usan cookies.

---

## Uso desde Claude y Codex

- **Claude Code:** el agente `tiktok-analyst` (`~/.claude/agents/tiktok-analyst.md`) y la skill `transcriptex` (`~/.claude/skills/transcriptex/SKILL.md`) hacen que cualquier sesión de Claude, al recibir un link de TikTok, ejecute `transcriptex tiktok … --json`, lea `RESUMEN.md`/`analisis.json`, mire la hoja de contacto y devuelva el análisis. Las fuentes están en [`integrations/claude/`](integrations/claude/); para instalarlas:

  ```bash
  mkdir -p ~/.claude/agents ~/.claude/skills/transcriptex
  cp integrations/claude/agents/tiktok-analyst.md ~/.claude/agents/
  cp integrations/claude/skills/transcriptex/SKILL.md ~/.claude/skills/transcriptex/
  ```

- **Codex:** la skill está en [`integrations/codex/transcriptex/`](integrations/codex/transcriptex/):

  ```bash
  mkdir -p "${CODEX_HOME:-$HOME/.codex}/skills/transcriptex"
  cp -R integrations/codex/transcriptex/. "${CODEX_HOME:-$HOME/.codex}/skills/transcriptex/"
  ```

---

## Automatización: `--json` y códigos de salida

Todos los comandos de reporte (`run`, `audit`, `search`, `asr`, `scan`, `transcribe`, `tiktok`, `setup`) aceptan:

- `--json`: stdout lleva **un único** documento JSON `{"command", "success", "exit_code", "report"}`, o `{"command", "success": false, "exit_code", "error", "error_type"}` si hay error. El progreso y los diagnósticos van a stderr.
- `--quiet`: sin resumen final.

| Código | Significado |
|---|---|
| 0 | Todo OK |
| 1 | Error fatal (argumentos, archivos, red) |
| 2 | Terminó con avisos (algún ítem falló, sin coincidencias, pendientes) |
| 130 | Interrumpido con Ctrl+C |

---

## Versiones, datos y diagnóstico

- `transcriptex --version` muestra la versión del binario. `transcriptex doctor` muestra además el backend de GPU compilado, la versión de whisper.cpp, las herramientas gestionadas (con versión, origen y fecha de instalación) y los modelos presentes.
- **Carpeta de datos** (modelos y herramientas): `~/.local/share/transcriptex` en Linux, `~/Library/Application Support/com.nyro.transcriptex` en macOS y `%APPDATA%\nyro\transcriptex\data` en Windows. Con `TRANSCRIPTEX_HOME=/ruta` se usa otra carpeta, útil para instalaciones portátiles o servidores.
- **yt-dlp** se usa como binario oficial autónomo, verificado con SHA-256, y se renueva solo cuando tiene más de 10 días (YouTube y TikTok cambian seguido). `transcriptex setup --update` lo fuerza. Con `TRANSCRIPTEX_SYSTEM_TOOLS=1` se prefiere el del PATH.
- **ffmpeg:** se usa el del sistema si existe; si no, se descarga una compilación estática. **Deno** solo se descarga si no hay Node, Deno ni Bun (lo pide yt-dlp para YouTube).
- Rutas explícitas: `TRANSCRIPTEX_YTDLP`, `TRANSCRIPTEX_FFMPEG`, `TRANSCRIPTEX_FFPROBE`, `TRANSCRIPTEX_DENO`.

---

## Compilar desde el código

Requisitos: Rust 1.85+, CMake y un compilador C++ (whisper.cpp se compila dentro).

```bash
cargo install --git https://github.com/marcksdbgg/transcriptex                    # CPU (Metal en macOS)
cargo install --git https://github.com/marcksdbgg/transcriptex --features cuda    # NVIDIA (requiere CUDA toolkit)
cargo install --git https://github.com/marcksdbgg/transcriptex --features vulkan  # cualquier GPU (requiere Vulkan SDK)
```

Desarrollo:

```bash
cargo test                       # 100+ pruebas sin red ni modelos
cargo build --release --features cuda
scripts/gen-cli-docs.sh          # regenera docs/cli.md
```

Las versiones se publican con un tag `vX.Y.Z`; [`.github/workflows/release.yml`](.github/workflows/release.yml) compila las variantes para Linux (x86_64/aarch64), Windows y macOS (arm64/x86_64), y publica los archivos con `SHA256SUMS` y los instaladores.

---

## Arquitectura

```
src/
├── main.rs            CLI (clap), compatibilidad de argumentos y despacho
├── report.rs          contrato --json/--quiet, errores tipados, códigos de salida
├── asr.rs             whisper.cpp (whisper-rs): GPU→CPU, VAD Silero, tiempos por palabra
├── audio.rs           decodificación a 16 kHz mono (ffmpeg para MP4/AAC, Symphonia para WAV/MP3/FLAC/OGG)
├── models.rs          descarga de modelos Whisper (ggml), VAD y OCR
├── tools.rs           yt-dlp / ffmpeg / Deno gestionados con manifest de versiones
├── ytdlp.rs           envoltura de yt-dlp y clasificación de errores
├── subtitles.rs       parsers VTT/SRT/JSON3/TTML y elección de pista
├── youtube.rs, urls.rs, fsutil.rs, index.rs    cliente YouTube, URLs, nombres de archivo, video_index.csv
├── cmd_*.rs           run, asr, audit, search, scan, cookies, transcribe, doctor/setup
├── realtime/          live_decoder (decodificación por pausas), session, linux (parec), cpal_backend (Windows/macOS)
└── tiktok/            client (página, comentarios, perfil), keyframes (cuadros + OCR + hoja de contacto), analysis (árbol, resumen, Markdown)
```

---

## Versión Python anterior

La implementación original en Python (0.1) sigue en `transcriptex/` y `tests/` como referencia mientras dure la transición, y no se instala con el binario. Sus problemas conocidos, resueltos en 1.x, eran:

- faster-whisper 1.2 es incompatible con PyAV 16 (`metadata_errors`).
- Las librerías CUDA instaladas con pip no se cargaban en Linux.
- La autoinstalación fallaba en entornos creados con `uv`, que no traen pip.

Si todavía la usas: `pip install -e .` (ya fija `av<16`).
