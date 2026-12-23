---
name: transcriptex
description: Transcribir y analizar videos y audio con la herramienta local transcriptex. Sirve para cualquier link (YouTube, Shorts, playlists, TikTok, Instagram, X…) o archivo local, canales completos de YouTube, búsqueda en transcripciones y reuniones en vivo. Entrega una carpeta con metadatos, transcripción TXT/SRT/VTT/JSON, cuadros con OCR, comentarios en árbol y RESUMEN.md. Úsala para cualquier tarea de voz a texto, para «analiza este video/link» o para «qué dicen los comentarios».
---

# transcriptex

Binario local (`command -v transcriptex`; `transcriptex --version` ≥ 1.1). Descarga solo sus modelos y herramientas. No usa Python ni APIs en la nube, y no inicia sesión. Documentación: <https://github.com/marcksdbgg/transcriptex/tree/main/docs>.

## Elegir el comando

| Entrada / pedido | Comando |
|---|---|
| Cualquier link o archivo (sin preferencia) | `transcriptex "<link|archivo>" --json` (elige solo) |
| Link de TikTok (video, foto, perfil, vm.tiktok.com) | `transcriptex tiktok LINK… -o DIR --json`, y responde con números, autor, qué muestra, qué dice, comentarios y hallazgos |
| Video de YouTube, Short, playlist u otro sitio | `transcriptex video LINK… -o DIR --json`, y responde con resumen con tiempos, pantalla, comentarios y datos detectados |
| Solo el texto de un archivo o URL | `transcriptex transcribe ENTRADA… --format txt|srt|vtt|json --json` |
| Canal completo de YouTube | `transcriptex run URL -o DIR --json`, luego `transcriptex asr DIR/<Canal> --json` |
| Buscar en un canal descargado | `transcriptex search DIR/<Canal> "consulta" --json` |
| Reunión en vivo (con autorización) | `transcriptex realtime --language es --output OUT/reunion.txt` |

Pasa todos los links en **una** llamada (el modelo se carga una vez). Si el usuario no da carpeta, usa la configurada (`transcriptex config show`) o `-o ~/transcriptex/...`.

## Leer el resultado

- Con `--json`, stdout trae un solo JSON: `{"command","success","exit_code","report"}`. Códigos de salida: 0 OK, 2 alguno falló, 1 error.
- `video`/`tiktok` → `report.results[]`, con `output_dir`, `summary_md`, `analysis_json`, `plain_text`/`transcript_txt` (video), `transcript_source`, `stats`, `frames`, `comments_fetched`, `detected`, `warnings`.
- Lee `RESUMEN.md` primero y mira `frames/contact_sheet.jpg` para describir lo que se ve. El OCR puede equivocarse; contrástalo con la imagen.
- Texto completo: `texto.txt` (prosa) o `transcripcion.txt` (`[MM:SS.s]` por frase). Comentarios: `comentarios.md` (árbol) o `comentarios.json`.
- `transcribe` → `report.output_file` (o `report.results[].output_file` con varias entradas).

## Opciones frecuentes

- `--language es`: fija el idioma (más preciso).
- `--source auto|subtitles|asr|none` (video/transcribe): subtítulos primero o Whisper local.
- `--frames auto|on|off`, `--max-frames N`, `--max-comments N` (video; 0 = sin comentarios), `--limit N` (playlists), `--save-media audio|video`.
- TikTok: `--top N --scan M` para perfiles; `--no-comments`, `--no-frames`, `--no-transcribe`.
- Persistir valores por defecto: `transcriptex config set language es` y `transcriptex config set video_output ~/…`.

## Reglas

- No inventes datos que no estén en los archivos. El enlace de la bio de TikTok y los comentarios ocultos no son obtenibles.
- Respeta el alcance: un video va con `video`, no descargues un canal entero.
- Si yt-dlp falla al extraer, ejecuta `transcriptex setup --update` y reintenta una vez. Si un sitio pide sesión, informa que hacen falta cookies.
- No ejecutes `transcriptex cookies` sin que el usuario lo pida.
- Diagnóstico: `transcriptex doctor --json`.
