# `video`: análisis completo de cualquier link de video

Sirve para YouTube (videos, Shorts, transmisiones terminadas, playlists) y para cualquier sitio que soporte yt-dlp. TikTok tiene su comando propio con más datos: [tiktok.md](tiktok.md).

```bash
transcriptex video "https://www.youtube.com/watch?v=ID"
transcriptex "https://youtu.be/ID"                                   # atajo
transcriptex video URL1 URL2 URL3 --json                             # varios, un solo modelo cargado
transcriptex video "https://www.youtube.com/playlist?list=PL…" --limit 10
```

## Qué entrega

Carpeta `<salida>/<sitio>/<autor>/<AAAA-MM-DD>_<id>/` (por defecto `output/videos/…`):

| Archivo | Contenido |
|---|---|
| `RESUMEN.md` | Lectura rápida: título, números, autor, descripción, etiquetas, capítulos, datos detectados (precios, teléfonos, códigos, RUC), cuadros clave, transcripción y resumen de comentarios |
| `analisis.json` | Todo junto (ver *Estructura de analisis.json*) |
| `metadata.json` | id, título, URL, sitio, fecha (hora de Lima), duración, idioma, vistas, likes, cantidad de comentarios, autor (nombre, id, URL, seguidores, verificado), descripción y contactos en ella, etiquetas, categorías, capítulos, miniatura, subtítulos disponibles |
| `transcripcion.txt` | Una línea por frase con su tiempo: `[MM:SS.s] texto` |
| `texto.txt` | Prosa limpia, sin tiempos; un párrafo nuevo tras cada pausa de 3 s o más |
| `transcripcion.srt` / `.vtt` | Subtítulos listos para reproductores y editores |
| `transcripcion.json` | `[{"start", "end", "text"}]` en segundos |
| `miniatura.jpg` | Miniatura del video |
| `frames/frame_NN_SSSS.SSs.jpg` | Cuadros clave (cambios de escena y de texto en pantalla, sin duplicados casi iguales) |
| `frames/contact_sheet.jpg` | Hoja de contacto con el segundo y el texto OCR de cada cuadro |
| `frames.json` | OCR por cuadro (texto, cajas, entidades) y texto en pantalla consolidado |
| `comentarios.json` / `comentarios.md` | Árbol comentario → respuestas en orden cronológico, con autor, fecha, likes, fijado, si el autor del video respondió o dio corazón; categorías y preguntas sin respuesta |
| `audio.*` / `video.mp4` | Solo con `--save-media audio` o `--save-media video` |

`<salida>/indice.md` lista todos los videos analizados, del más nuevo al más antiguo.

## Cómo obtiene la transcripción

| `--source` | Comportamiento |
|---|---|
| `auto` (defecto) | Usa los subtítulos del video si existen: los manuales primero, luego los automáticos, en el orden de `--lang-priority` o `--language`, si no `es,en`. Si no hay, descarga el audio y transcribe localmente con Whisper |
| `subtitles` | Solo subtítulos; nunca descarga audio para transcribir |
| `asr` | Siempre Whisper local, aunque existan subtítulos (útil si los automáticos son malos) |
| `none` | Sin transcripción (solo metadatos, cuadros y comentarios) |

Los subtítulos automáticos «rodantes» de YouTube, que repiten cada línea, se limpian para que cada frase aparezca una sola vez.

## Opciones

| Opción | Defecto | Descripción |
|---|---|---|
| `-o, --output` | `output/videos` (`video_output` en la configuración) | Carpeta raíz |
| `--source` | `auto` | `auto`, `subtitles`, `asr` o `none` |
| `--language` | autodetectar (`language`) | Idioma del audio y de los subtítulos preferidos |
| `--lang-priority` | `--language` o `es,en` | Orden de idiomas de subtítulos, p. ej. `es,es-419,en` |
| `--frames` | `auto` (`video_frames`) | `auto`: cuadros solo en videos de hasta 15 min; `on`: siempre; `off`: nunca |
| `--max-frames` | `12` (`max_frames`) | Cuadros clave por video |
| `--max-comments` | `500` (`video_max_comments`) | Comentarios por video, respuestas incluidas (máximo 10 por hilo); `0` = sin comentarios |
| `--limit` | `0` (todos) | Playlists: cuántos videos analizar |
| `--save-media` | `none` | `audio` o `video`: guarda el medio en la carpeta |
| `--model`, `--device`, `--beam-size`, `--no-vad` | `large-v3-turbo`, `auto`, `1` | Whisper (solo si se transcribe localmente) |
| `--cookies` | cookies guardadas | `cookies.txt` para contenido restringido |
| `--json`, `--quiet`, `--verbose` | | Contrato para agentes y diagnóstico |

## Rendimiento (equipo con RTX 4060)

| Caso | Tiempo |
|---|---|
| Video de 7 min con subtítulos, 12 cuadros y 500 comentarios | ~45 s; los comentarios y los cuadros corren en paralelo |
| Short de 1 min con ASR local, cuadros y 50 comentarios | ~45 s |
| Video de 50 min con subtítulos, sin cuadros ni comentarios | ~10 s |

Lo más lento suele ser la descarga de comentarios: YouTube los entrega por páginas. Si no los necesitas, usa `--max-comments 0`.

## Estructura de `analisis.json`

```text
success, analysis_version, tool, generated_at, input_url, output_dir
files        { metadata, transcript{txt,srt,vtt,json,plain}, thumbnail, frames, contact_sheet, frames_json, comments, comments_md, media, summary_md, analysis }
metadata     (= metadata.json)
transcript   { source: "subtitles:manual|subtitles:auto|asr:<modelo>", language, error, segments[{start,end,text}], text }
frames       { stats{duration_s,samples,candidates,selected,sample_fps}, frames[{index,time_s,timestamp,file,reason,score,ocr_text,ocr_lines,entities}], on_screen_text[{text,first_seen_s,seen_in}], contact_sheet }
comments     { summary{top_level, replies_fetched, total_fetched, total_reported_by_tiktok*, unique_commenters, creator_messages,
                       categories_all_messages, categories_top_level, questions_top_level, questions_unanswered_by_creator,
                       top_liked[], unanswered_questions[], creator_answers[], per_day{}}, tree[…], max_requested }
detected     { precios[], telefonos[], codigos[], ruc[] }
warnings[], timing{ metadata_s, subtitles_s, download_s, transcribe_s, frames_s, comments_s, total_s }
```

\* `total_reported_by_tiktok` es el total que informa el sitio. El nombre es histórico y vale para cualquier sitio.

## Límites

- Los sitios que exigen sesión (Vimeo con el cliente web, parte de Instagram) fallan con un mensaje claro de yt-dlp. Pasa cookies con `--cookies`.
- Las transmisiones en vivo en curso se rechazan; para eso está `realtime`.
- Los videos de más de 15 min no generan cuadros salvo con `--frames on`. En videos largos, la frecuencia de muestreo baja para no pasar de 600 muestras.
