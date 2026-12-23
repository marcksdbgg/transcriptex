# `transcribe`: solo la transcripción, de archivos o URLs

```bash
transcriptex transcribe reunion.mp4                          # reunion.txt junto al archivo
transcriptex reunion.mp4                                     # atajo para archivos existentes
transcriptex transcribe audio.m4a --format srt --language es
transcriptex transcribe a.mp4 b.mp3 c.wav -o ./textos        # un solo modelo para todos
transcriptex transcribe "https://www.youtube.com/watch?v=ID" --format json --json
```

Úsalo cuando solo necesitas el texto. Para la carpeta completa de un link (metadatos, cuadros, comentarios) usa [`video`](video.md) o [`tiktok`](tiktok.md).

## Formatos (`--format`)

| Formato | Contenido |
|---|---|
| `txt` (defecto) | Texto limpio: un párrafo nuevo tras cada pausa de 3 s o más |
| `srt` | Subtítulos numerados: `00:00:01,000 --> 00:00:03,500` |
| `vtt` | WebVTT |
| `json` | `[{"start", "end", "text"}]` |

El archivo se llama como la entrada (`reunion.srt`). Con URLs se llama `transcript_<id>.<formato>`. Se escribe de forma atómica, así que nunca queda un archivo a medias.

## Fuente para URLs (`--source`)

- `auto` (defecto): subtítulos existentes primero, en el orden de `--lang-priority` o `--language`, si no `es,en`. Si no hay, se descarga el audio y se usa Whisper.
- `subtitles`: solo subtítulos; si no hay, falla y nunca usa ASR.
- `asr`: siempre Whisper local.

## Opciones

| Opción | Defecto | Descripción |
|---|---|---|
| `-o, --output` | junto al archivo / carpeta actual (`transcribe_output`) | Carpeta de salida |
| `--format` | `txt` | `txt`, `srt`, `vtt` o `json` |
| `--language` | autodetectar (`language`) | `es`, `en`, … |
| `--model` | `large-v3-turbo` (`model`) | `tiny`, `base`, `small`, `medium`, `large-v3`, `large-v3-turbo`, variantes `-q5_0` o la ruta a un `.bin` de whisper.cpp |
| `--device` | `auto` (`device`) | `auto`, `cuda` o `cpu` |
| `--beam-size` | `1` | 5 explora más candidatos, más lento |
| `--no-vad` | | Desactiva el filtro de silencios (Silero VAD) |
| `--source`, `--lang-priority`, `--cookies` | | Solo para URLs |
| `--batch-size`, `--compute-type` | | Se aceptan por compatibilidad con 0.1; no tienen efecto |
| `--json`, `--quiet`, `--verbose` | | |

## Reporte `--json`

Con una sola entrada:

```json
{"command":"transcribe","success":true,"exit_code":0,"report":{
  "success":true,"input":"reunion.mp4","output_file":"/ruta/reunion.txt","language":"es",
  "source":"asr","segments":42,"duration_seconds":600.0,"device":"cuda",
  "timing":{"download_s":0.0,"recognition_with_load_s":9.1,"total_s":9.2},"subtitle_fallback_reason":""}}
```

`source` vale `manual`, `auto` (subtítulos) o `asr`. Con varias entradas, el reporte es `{"results":[…],"processed_ok":N,"failed":M}`, y el código de salida es 2 si alguna falló.

## Formatos de audio y video

Acepta cualquier formato que lea ffmpeg (MP4, MKV, MOV, WebM, M4A, AAC, Opus, MP3, WAV, FLAC, OGG…). Los contenedores con AAC se decodifican con ffmpeg (incluido HE-AAC); WAV, MP3, FLAC y OGG, con el decodificador interno.
