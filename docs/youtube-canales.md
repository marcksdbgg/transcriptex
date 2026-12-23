# Canales de YouTube: `run`, `asr`, `scan`, `audit`, `search`

Flujo típico:

```bash
transcriptex run "https://www.youtube.com/@canal" -o ./output          # 1. subtítulos de todos los videos
transcriptex asr "output/Canal" --language es                           # 2. Whisper para los que no tienen
transcriptex scan "output/Canal" --no-interactive                       # 3. qué falta
transcriptex audit "output/Canal"                                       # 4. índice vs archivos
transcriptex search "output/Canal" "palabra clave" --export-top 10      # 5. buscar y exportar
```

Para **un solo video** usa [`video`](video.md), no `run`.

## Estructura de la carpeta del canal

```
output/<Canal>/
├── <Playlist> [PLxxxx]/Título del video [VIDEOID].txt
├── Sin_Playlist/Título [VIDEOID].txt
└── _meta/
    ├── video_index.csv        índice central (un video por fila)
    ├── playlists.csv          playlist_id,title,url,video_count,folder
    ├── run_report.json, asr_progress.json, audit_*.json, scan_*.json …
```

Cada transcripción empieza con un encabezado fijo:

```
Title: …
Video ID: …
Video URL: https://www.youtube.com/watch?v=…
Channel: …
Subtitle language: es
Subtitle source: manual | auto | asr
Generated at: 2026-12-22T10:20:30+00:00

-----

<texto>
```

Columnas de `video_index.csv` (en este orden, con CRLF, sin BOM):

`video_id,title,url,assigned_playlist_id,assigned_playlist_title,all_playlist_ids,all_playlist_titles,folder,transcript_path,status,language,source,error`

Valores de `status`:

| Valor | Significado |
|---|---|
| `ok` | Transcripción escrita |
| `existing` | Ya estaba en disco (`run` sin `--force`) |
| `no_subtitles` | Sin subtítulos: candidato para `asr` |
| `no_text` | Los subtítulos estaban vacíos |
| `failed` | Falló tras los reintentos |
| `no_speech` | `asr` no encontró voz |
| `indexed` | Solo descubierto por `scan` |

## `run`: exportar subtítulos de un canal

No descarga audio: solo los subtítulos de YouTube (manuales primero, luego automáticos). Un video que está en varias playlists se copia en cada carpeta.

| Opción | Defecto | |
|---|---|---|
| `-o, --output` | `output` (`run_output`) | Carpeta raíz; adentro se crea la carpeta del canal |
| `--lang-priority` | `es,en` | Orden de idiomas |
| `--tabs` | `videos,shorts,streams` | Pestañas de respaldo si falla la playlist de subidas |
| `--retries` / `--timeout` / `--sleep` | `2` / `30` / `0` | Red |
| `--force` | | Rehacer aunque ya exista |
| `--cookies` | cookies guardadas (`cookies`) | Para videos solo para miembros o con restricción de edad |

Códigos de salida: 0 si todo salió OK, 2 si algún video falló.

## `asr`: Whisper para los videos sin subtítulos

Lee `video_index.csv` y transcribe los `no_subtitles`, más los `failed` si pasas `--include-failed`. Guarda el índice después de cada video, así que se puede interrumpir y reanudar.

| Opción | Defecto | |
|---|---|---|
| `--model` / `--device` / `--language` / `--beam-size` | `large-v3-turbo` / `cuda` / `es` / `1` | `--device auto` también vale; usa la GPU compilada o la CPU |
| `--limit` | `0` | Máximo de videos (0 = todos) |
| `--include-failed`, `--force` | | Ampliar o rehacer |
| `--download-workers` | `4` | Descargas en paralelo mientras la GPU transcribe |
| `--sleep`, `--rate-limit-wait`, `--max-rate-limit-waits` | `2`, `60`, `3` | Pausas ante el límite de velocidad de YouTube |
| `--retries` | `2` | Reintentos por video |

## `scan`: conciliar el canal con lo que hay en disco

```bash
transcriptex scan "output/Canal" --no-interactive               # modo carpeta
transcriptex scan "https://www.youtube.com/@canal" -o output    # modo URL: actualiza el inventario
```

Reporta los pendientes (sin transcripción). Sin `--no-interactive` abre un menú paginado (`--page-size`). En modo URL conserva los estados existentes del índice.

## `audit`: índice frente a archivos

Detecta transcripciones faltantes, huérfanas o duplicadas. `--rename-legacy` renombra archivos al formato `Título [ID].txt`. `--no-write-files` evita escribir los reportes en `_meta/`. Código de salida 2 si hay videos indexados sin transcripción.

## `search`: buscar en las transcripciones

```bash
transcriptex search "output/Canal" "ceviche de pescado"                  # tokens (OR), ordenados por relevancia
transcriptex search "output/Canal" "ceviche limón" --match-all          # todos los tokens
transcriptex search "output/Canal" "\bS/\s?\d+" --regex
transcriptex search "output/Canal" "receta" --fields title,transcript --status ok --top 50
transcriptex search "output/Canal" "receta" --save-csv --export-top 10 --zip
```

| Opción | Defecto | |
|---|---|---|
| `--fields` | `title,playlist,video_id,transcript` | Dónde buscar |
| `--status` | todos | Filtrar por estado del índice |
| `--top` | `25` | Resultados mostrados |
| `--match-all`, `--regex`, `--case-sensitive` | | Modo de búsqueda |
| `--snippet-len` | `140` | Largo del fragmento de contexto |
| `--save-csv` | | Guarda los resultados en CSV |
| `--export-top N`, `--export-all`, `--export-ids`, `--export-indices`, `--export-dir`, `--zip` | | Copiar las transcripciones encontradas a una carpeta o ZIP |

Código de salida 2 si no hubo coincidencias.

## Cookies

Para videos solo para miembros, con restricción de edad o privados propios: `transcriptex cookies` (ver [configuracion.md](configuracion.md#cookies-de-youtube)).
