# AGENTS.md

## Setup

- Rust 1.85+ (probado con 1.93), CMake y un compilador C++: whisper.cpp se compila dentro de `whisper-rs-sys`.
- GPU opcional en tiempo de compilación: `--features cuda` (CUDA toolkit), `--features vulkan` (Vulkan SDK; si faltan los headers, define `VULKAN_SDK` con `include/`, `lib/` y `bin/glslc`); en macOS siempre se compila con Metal.
- En tiempo de ejecución no hay dependencias: yt-dlp, ffmpeg (si no está en el PATH), Deno (si no hay Node/Deno/Bun), los modelos Whisper/VAD y los modelos OCR se descargan en `util::data_dir()` (`TRANSCRIPTEX_HOME` la reemplaza).

## Commands

```bash
cargo test                                   # pruebas unitarias, sin red ni modelos
cargo build --release --features cuda        # binario en target/release/transcriptex
target/release/transcriptex doctor           # backend GPU, herramientas y modelos
scripts/gen-cli-docs.sh                      # regenera docs/cli.md desde --help
```

Si otro proceso está compilando, usa un `CARGO_TARGET_DIR` propio para no bloquearte. CI: `.github/workflows/ci.yml`. Releases (tag `vX.Y.Z`): `.github/workflows/release.yml`, más `packaging/install.sh` e `install.ps1`.

## Architecture

Un solo crate binario (`src/`). Subcomandos despachados desde `main.rs`:

| Command | Module | Purpose |
|---|---|---|
| `run` | `cmd_run.rs` + `youtube.rs` | Exporta los subtítulos de un canal (sin descargar audio) |
| `transcribe` | `cmd_transcribe.rs` | Uno o varios archivos/URLs; subtítulos primero y ASR local como respaldo, con un solo modelo |
| `asr` | `cmd_asr.rs` | ASR por lotes para los videos `no_subtitles` del índice |
| `realtime` | `realtime/` | Linux con `parec` (PipeWire/Pulse), Windows (WASAPI loopback) y macOS vía cpal; decodificación por pausas y pasada final |
| `audit` / `search` / `scan` | `cmd_audit.rs`, `cmd_search.rs`, `cmd_scan.rs` | Índice frente a disco, búsqueda y conciliación |
| `cookies` | `cmd_cookies.rs` | Exporta cookies con `yt-dlp --cookies-from-browser` (solo si se pide) |
| `tiktok` | `tiktok/` | Metadatos de la página, comentarios en árbol, cuadros con OCR (ocrs), transcripción, RESUMEN.md |
| `video` | `cmd_video.rs` | Cualquier link compatible con yt-dlp (YouTube, Shorts, playlists…): metadatos, subtítulos o ASR, cuadros + OCR, comentarios vía yt-dlp; reutiliza `tiktok::keyframes` y `tiktok::analysis` |
| `config` | `config.rs` | `config.toml` → variables `TRANSCRIPTEX_*` al iniciar; las opciones con `env = …` las leen |
| `doctor` / `setup` | `cmd_doctor.rs` | Diagnóstico y descargas anticipadas |

Módulos compartidos:
- `report.rs`: contrato `--json`/`--quiet`, `out!`, errores tipados.
- `asr.rs`: whisper-rs, VAD Silero, paso de GPU a CPU, tiempos por palabra y partición en frases.
- `audio.rs`, `models.rs`, `tools.rs`, `ytdlp.rs`, `subtitles.rs`.
- `fsutil.rs`, `urls.rs`, `index.rs` (`video_index.csv`).

La implementación Python 0.1 (`transcriptex/`, `tests/`, `pyproject.toml`) se conserva como referencia de comportamiento; no la amplíes.

## Conventions

- Los archivos de transcripción siguen el patrón `Title [VIDEOID].txt`, con un bloque de metadatos como cabecera.
- `_meta/video_index.csv` es el índice central (columnas fijas, CRLF, sin BOM); todos los pipelines lo leen y escriben de forma atómica.
- Todo texto para humanos pasa por `out!` o `eprintln!`; nunca uses `println!` directo en un comando (con `--json`, stdout lleva un único documento JSON).
- Los errores de argumentos usan `report::value_error` para que `error_type` sea estable.
- Sin subcomando (`main::route`): TikTok → `tiktok`; canal de YouTube → `run`; otro link http(s) → `video`; archivo existente → `transcribe`; resto → `run`.
- Configuración: flag > variable `TRANSCRIPTEX_*` > `config.toml` > defecto. Al agregar una opción configurable, declara `env = "TRANSCRIPTEX_X"` en clap, regístrala en `config::KEYS` y documéntala en `docs/configuracion.md`.
- Documentación: cada comando tiene su guía en `docs/`. Si cambian las opciones, regenera `docs/cli.md` con `scripts/gen-cli-docs.sh` y actualiza la guía y las skills de `integrations/`.

## Automation and live invariants

- Los comandos de reporte mantienen stdout como un solo documento JSON con `--json`; los diagnósticos van a stderr, también desde módulos anidados y caminos de error.
- `transcribe --format json` escribe los segmentos, mientras que `--json` imprime un reporte. Con varios inputs se reutiliza un AsrEngine perezoso y se devuelve `report.results`.
- En URLs, `--source auto` prefiere los subtítulos; `subtitles` nunca debe invocar ASR.
- Los subtítulos con tiempo pasan por `subtitles::dedupe_rolling`, porque los automáticos de YouTube repiten la línea anterior en cada cue.
- Audio: los contenedores con AAC (MP4/M4A/MOV/WebM/MKV) se decodifican con ffmpeg, porque Symphonia no soporta HE-AAC y produciría basura sin avisar. Symphonia solo para WAV/MP3/FLAC/OGG.
- whisper-rs: `set_vad_model_path` va antes de `enable_vad` (si no, hace panic).
- TikTok: sin navegador, sin login y sin cookies del usuario. Los comentarios se obtienen con varias pasadas de paginación unidas por `cid`, y nunca se esquiva el WAF de la página de perfil.
- Realtime: los previews son provisionales y solo los eventos confirmados entran al TXT. Los cortes forzados conservan solapamiento y filtran las palabras ya confirmadas por tiempo.
- SIGINT (flag global `report::interrupted()`) debe detener la captura, vaciar los frames en cola y cerrar la frase. La finalización usa audio temporal por fuente; solo `--record-audio` conserva los WAV.
- Mantén aisladas las fuentes de micrófono y de aplicación. Nunca recuperes un `--monitor-stream` desaparecido pasando a todo el audio del sistema. Las etiquetas de fuente no son diarización.
- Valida los nombres de fuente antes de abrir `parec`: PipeWire podría enrutar un destino desconocido al micrófono por defecto. Desactiva el fallback/reconexión de nodos y verifica la ruta real de captura. La captura aislada de un sink-input de PipeWire usa `target.object`, no un índice de source normal.
