# Configuración, carpetas, herramientas y modelos

## Precedencia

**flag de la CLI > variable de entorno `TRANSCRIPTEX_<CLAVE>` > `config.toml` > valor por defecto**

```bash
transcriptex config init                 # crea config.toml con una plantilla comentada
transcriptex config set language es
transcriptex config set model large-v3-turbo-q5_0
transcriptex config set video_output ~/transcriptex/videos
transcriptex config show                 # valores efectivos y de dónde salen
transcriptex config keys                 # todas las claves
transcriptex config path                 # ubicación del archivo
transcriptex config unset model
```

## Claves

| Clave | Variable | Comandos | Descripción |
|---|---|---|---|
| `language` | `TRANSCRIPTEX_LANGUAGE` | transcribe, video, tiktok, asr, realtime | Idioma del audio (`es`, `en`, …; vacío = autodetectar) |
| `model` | `TRANSCRIPTEX_MODEL` | ídem | Modelo Whisper o ruta a un `.bin` |
| `device` | `TRANSCRIPTEX_DEVICE` | ídem | `auto`, `cuda` o `cpu` |
| `beam_size` | `TRANSCRIPTEX_BEAM_SIZE` | ídem | Beam search |
| `cookies` | `TRANSCRIPTEX_COOKIES` | run, scan, asr, transcribe, video | `cookies.txt` para YouTube |
| `run_output` | `TRANSCRIPTEX_RUN_OUTPUT` | run, scan | Carpeta raíz de canales |
| `transcribe_output` | `TRANSCRIPTEX_TRANSCRIBE_OUTPUT` | transcribe | Carpeta de salida |
| `video_output` | `TRANSCRIPTEX_VIDEO_OUTPUT` | video | Carpeta raíz de `video` |
| `tiktok_output` | `TRANSCRIPTEX_TIKTOK_OUTPUT` | tiktok | Carpeta raíz de `tiktok` |
| `max_frames` | `TRANSCRIPTEX_MAX_FRAMES` | video, tiktok | Cuadros clave por video |
| `video_max_comments` | `TRANSCRIPTEX_VIDEO_MAX_COMMENTS` | video | Comentarios por video (0 = sin comentarios) |
| `video_frames` | `TRANSCRIPTEX_VIDEO_FRAMES` | video | `auto`, `on` u `off` |
| `home` | `TRANSCRIPTEX_HOME` | todos | Carpeta de datos (modelos y herramientas) |
| `system_tools` | `TRANSCRIPTEX_SYSTEM_TOOLS` | todos | `1` = usar el yt-dlp del PATH |

Ejemplo de `config.toml`:

```toml
language = "es"
model = "large-v3-turbo"
video_output = "/home/yo/transcriptex/videos"
tiktok_output = "/home/yo/transcriptex/tiktok"
video_max_comments = "1000"
```

**Ubicación del archivo:** `~/.config/transcriptex/config.toml` en Linux, `~/Library/Application Support/com.nyro.transcriptex/config.toml` en macOS, `%APPDATA%\nyro\transcriptex\config\config.toml` en Windows. `TRANSCRIPTEX_CONFIG=/ruta/config.toml` usa otro archivo, y con `TRANSCRIPTEX_HOME` queda en `<home>/config/`.

## Carpeta de datos

Ahí se guardan los modelos y las herramientas descargadas. La ruta exacta aparece en `transcriptex doctor`:

| Sistema | Ruta |
|---|---|
| Linux | `~/.local/share/transcriptex/` |
| macOS | `~/Library/Application Support/com.nyro.transcriptex/` |
| Windows | `%APPDATA%\nyro\transcriptex\data\` |

Con `TRANSCRIPTEX_HOME=/ruta`, todo queda en esa carpeta. Sirve para instalaciones portátiles, discos externos y servidores.

## Herramientas gestionadas

| Herramienta | Origen | Actualización |
|---|---|---|
| yt-dlp | Binario oficial autónomo de GitHub, verificado con SHA-256 | Solo, cuando tiene más de 10 días; `transcriptex setup --update` lo fuerza |
| ffmpeg / ffprobe | El del sistema si existe; si no, una compilación estática | Manual (borra `tools/ffmpeg`) |
| Deno | Solo si no hay Node, Deno ni Bun (lo pide yt-dlp para YouTube) | Manual |

`tools/manifest.json` registra la versión, el origen y la fecha de cada una. Para usar rutas propias: `TRANSCRIPTEX_YTDLP`, `TRANSCRIPTEX_FFMPEG`, `TRANSCRIPTEX_DENO`.

## Modelos

| Modelo | Tamaño | Uso |
|---|---|---|
| `large-v3-turbo` | 1,6 GB | Defecto con GPU: rápido y preciso |
| `large-v3-turbo-q5_0` | 550 MB | Defecto en CPU (`--model auto` / `setup`) |
| `large-v3` | 3 GB | Algo más preciso y más lento |
| `medium`, `small`, `base`, `tiny` (y `.en`) | 1,5 GB … 75 MB | Equipos modestos o pruebas |
| ruta a un `.bin` | — | Cualquier modelo ggml de whisper.cpp |

Se descargan de Hugging Face (`ggerganov/whisper.cpp`) la primera vez. Además se usan el VAD `ggml-silero-v5.1.2.bin` y los modelos de OCR `text-detection.onnx` y `text-recognition.onnx`, de ocrs.

## Cookies de YouTube

Solo hacen falta para videos solo para miembros, con restricción de edad o privados propios:

```bash
transcriptex cookies            # menú: elige el navegador y exporta con yt-dlp --cookies-from-browser
transcriptex cookies --status   # dónde están, cuántas, de cuándo
transcriptex cookies --remove
```

Se usan automáticamente en `run`, `scan`, `transcribe` y `video`, y en `asr` cuando se pasa `--cookies` o `--include-failed`. TikTok nunca usa cookies.
