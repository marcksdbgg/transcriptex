# Referencia de la CLI

Generada con `transcriptex <comando> --help` (transcriptex 1.1.0). Para regenerarla: `scripts/gen-cli-docs.sh`.

## transcriptex

```text
transcriptex — YouTube transcript CLI (no API key required).

Export transcripts from YouTube channels, transcribe local media, capture
live audio, audit transcript collections, search across transcripts and
analyze TikTok links — all from a single self-contained binary (whisper.cpp
for local ASR; yt-dlp, ffmpeg and models are downloaded and versioned
automatically on first use).

Usage: transcriptex <COMMAND>

Commands:
  run         Export subtitles from every video in a YouTube channel.
  audit       Compare a channel's index against actual transcript files.
  search      Search transcripts by keyword, phrase, regex, or video ID.
  asr         Transcribe 'no_subtitles' videos locally with Whisper (GPU).
  transcribe  Transcribe media files or video URLs (subtitles first, local ASR fallback).
  realtime    Live system/microphone transcription on Linux, Windows or macOS.
  scan        Cross-reference a channel's videos with transcripts on disk.
  cookies     Set up or manage YouTube cookies for authenticated downloads.
  tiktok      Full TikTok analysis: metadata, transcript, OCR keyframes and threaded comments.
  video       Full analysis of any video link (YouTube, Shorts, playlists, Instagram, X, Vimeo…):
              metadata, transcript, OCR keyframes, comments.
  config      Show or edit persistent defaults (config.toml): language, model, device, output
              folders…
  doctor      Show versions of the binary, managed tools, models and the compiled GPU backend.
  setup       Download yt-dlp, ffmpeg, the Whisper model, VAD and OCR models ahead of time.

Options:
  -h, --help     Print help
  -V, --version  Print version

Quick start:
  transcriptex setup
  transcriptex cookies
  transcriptex run "https://www.youtube.com/@channel" -o ./output
  transcriptex scan "output/My Channel" --no-interactive
  transcriptex search "output/My Channel" "keyword"
  transcriptex asr "output/My Channel" --device cuda --language es --include-failed
  transcriptex transcribe video.mp4 --format srt
  transcriptex tiktok "https://www.tiktok.com/@cuenta/video/123"

Subcommands:
  run         Export subtitles from every video in a YouTube channel.
  scan        Cross-reference a channel's videos with transcripts on disk.
  audit       Compare a channel's index against actual transcript files.
  search      Search transcripts by keyword, phrase, regex, or video ID.
  asr         Transcribe 'no_subtitles' videos locally with Whisper (GPU).
  transcribe  Transcribe local files or video URLs with Whisper.
  realtime    Live transcription of system audio / microphone.
  cookies     Set up or manage YouTube cookies for authenticated downloads.
  tiktok      Full TikTok analysis: metadata, transcript, OCR keyframes, comments.
  video       Full analysis of any video link (YouTube, Shorts, playlists, Instagram, X…).
  config      Persistent defaults (language, model, device, output folders).
  doctor      Show versions of the binary, tools, models and GPU backend.
  setup       Download tools and the default model ahead of time.

Configuration (flag > TRANSCRIPTEX_* env var > config.toml > default):
  transcriptex config init | show | keys | set KEY VALUE
  TRANSCRIPTEX_LANGUAGE / _MODEL / _DEVICE / _VIDEO_OUTPUT / _TIKTOK_OUTPUT / _RUN_OUTPUT ...

Environment variables:
  TRANSCRIPTEX_HOME          Data folder for models and tools (portable installs).
  TRANSCRIPTEX_SYSTEM_TOOLS  1 = prefer yt-dlp from PATH over the managed copy.
  TRANSCRIPTEX_YTDLP / TRANSCRIPTEX_FFMPEG / TRANSCRIPTEX_DENO  explicit tool paths.

Exit codes (consistent across every subcommand):
  0  success — every item processed without errors
  1  fatal error — bad arguments, missing files, network failure
  2  completed with warnings — some items failed, no matches, etc.

See README.md for the full command reference and architecture overview.
```

## transcriptex video

```text
Full analysis of any video link (YouTube, Shorts, playlists, Instagram, X, Vimeo…): metadata,
transcript, OCR keyframes, comments.

Usage: transcriptex video [OPTIONS] <INPUTS>...

Arguments:
  <INPUTS>...  Links de video o de playlist (cualquier sitio compatible con yt-dlp)

Options:
  -o, --output <OUTPUT>                Carpeta raíz de salida. Se crea
                                       <sitio>/<autor>/AAAA-MM-DD_id/ por video [env:
                                       TRANSCRIPTEX_VIDEO_OUTPUT=] [default: output/videos]
      --source <SOURCE>                Fuente de la transcripción: auto (subtítulos si hay, si no
                                       ASR), subtitles (nunca ASR), asr (siempre local), none
                                       [default: auto] [possible values: auto, subtitles, asr, none]
      --language <LANGUAGE>            Idioma del audio / subtítulos preferidos (vacío =
                                       autodetectar; subtítulos: es,en) [env:
                                       TRANSCRIPTEX_LANGUAGE=] [default: ""]
      --lang-priority <LANG_PRIORITY>  Preferencia de idiomas de subtítulos, separados por coma
                                       (default: --language o es,en) [default: ""]
      --frames <FRAMES>                Cuadros clave con OCR: auto (videos de hasta 15 min), on, off
                                       [env: TRANSCRIPTEX_VIDEO_FRAMES=] [default: auto] [possible
                                       values: auto, on, off]
      --max-frames <MAX_FRAMES>        Máximo de cuadros clave por video [env:
                                       TRANSCRIPTEX_MAX_FRAMES=] [default: 12]
      --max-comments <MAX_COMMENTS>    Máximo de comentarios (incluye respuestas); 0 = no bajar
                                       comentarios [env: TRANSCRIPTEX_VIDEO_MAX_COMMENTS=] [default:
                                       500]
      --limit <LIMIT>                  Playlists: máximo de videos a analizar (0 = todos) [default:
                                       0]
      --save-media <SAVE_MEDIA>        Guardar el medio descargado en la carpeta: none, audio o
                                       video [default: none] [possible values: none, audio, video]
      --model <MODEL>                  Modelo Whisper [env: TRANSCRIPTEX_MODEL=] [default:
                                       large-v3-turbo]
      --device <DEVICE>                Dispositivo de inferencia [env: TRANSCRIPTEX_DEVICE=]
                                       [default: auto] [possible values: auto, cuda, cpu]
      --beam-size <BEAM_SIZE>          Beam search [env: TRANSCRIPTEX_BEAM_SIZE=] [default: 1]
      --no-vad                         Desactivar el filtro de silencios (VAD)
      --cookies <COOKIES>              cookies.txt (YouTube con restricción de edad/miembros).
                                       Default: las guardadas con `transcriptex cookies` [env:
                                       TRANSCRIPTEX_COOKIES=] [default: ""]
      --verbose                        Salida detallada (incluye logs de yt-dlp)
      --quiet                          Suppress the human-readable summary printed at the end.
                                       Diagnostics go to stderr with --json; stdout contains only
                                       the JSON report
      --json                           Print a machine-readable JSON report to stdout instead of the
                                       human-readable summary. Exit codes remain identical. Useful
                                       for piping into jq, scripts, or AI agents
  -h, --help                           Print help

Examples:
  transcriptex video "https://www.youtube.com/watch?v=ID"
  transcriptex video "https://youtu.be/ID" "https://www.youtube.com/shorts/ID" --json
  transcriptex video "https://www.youtube.com/playlist?list=PL..." --limit 10
  transcriptex video URL --source asr --language es          # ignora subtítulos, transcribe
  localmente
  transcriptex video URL --frames on --max-frames 20 --max-comments 2000
  transcriptex video URL --save-media audio                   # guarda también el audio (o video)
  transcriptex "https://www.youtube.com/watch?v=ID"          # atajo: cualquier link de video basta

Salida por video: <output>/<sitio>/<autor>/AAAA-MM-DD_id/ con RESUMEN.md, analisis.json,
metadata.json, transcripcion.(txt|srt|vtt|json), texto.txt, miniatura.jpg, frames/, frames.json,
comentarios.json y comentarios.md. Además <output>/indice.md con todos los videos analizados.
TikTok tiene su comando propio (`tiktok`); canales completos de YouTube, `run`.

Exit codes:
  0  todos los videos analizados
  1  error fatal (o todos fallaron)
  2  alguno falló
```

## transcriptex tiktok

```text
Full TikTok analysis: metadata, transcript, OCR keyframes and threaded comments.

Usage: transcriptex tiktok [OPTIONS] <INPUTS>...

Arguments:
  <INPUTS>...  Links de TikTok: video, foto/carrusel, perfil o link corto

Options:
  -o, --output <OUTPUT>              Carpeta raíz de salida. Se crea @cuenta/AAAA-MM-DD_id/ por
                                     video [env: TRANSCRIPTEX_TIKTOK_OUTPUT=] [default:
                                     output/tiktok]
      --max-frames <MAX_FRAMES>      Máximo de cuadros clave por video [env:
                                     TRANSCRIPTEX_MAX_FRAMES=] [default: 12]
      --sample-fps <SAMPLE_FPS>      Muestras por segundo para buscar cuadros [default: 2]
      --top <TOP>                    Perfiles: cuántos videos más vistos analizar [default: 5]
      --scan <SCAN>                  Perfiles: cuántos videos recientes revisar para elegir los más
                                     vistos [default: 30]
      --max-comments <MAX_COMMENTS>  Límite de comentarios de primer nivel (0 = todos) [default: 0]
      --no-replies                   No bajar las respuestas de los comentarios
      --no-comments                  Omitir comentarios
      --no-frames                    Omitir cuadros clave y OCR
      --no-transcribe                Omitir la transcripción
      --keep-video                   Guardar el video descargado en la carpeta
      --language <LANGUAGE>          Idioma del audio (vacío = autodetectar) [env:
                                     TRANSCRIPTEX_LANGUAGE=] [default: es]
      --model <MODEL>                Modelo Whisper [env: TRANSCRIPTEX_MODEL=] [default:
                                     large-v3-turbo]
      --device <DEVICE>              Dispositivo de inferencia [env: TRANSCRIPTEX_DEVICE=] [default:
                                     auto] [possible values: auto, cuda, cpu]
      --beam-size <BEAM_SIZE>        Beam search [env: TRANSCRIPTEX_BEAM_SIZE=] [default: 1]
      --verbose                      Salida detallada
      --quiet                        Suppress the human-readable summary printed at the end.
                                     Diagnostics go to stderr with --json; stdout contains only the
                                     JSON report
      --json                         Print a machine-readable JSON report to stdout instead of the
                                     human-readable summary. Exit codes remain identical. Useful for
                                     piping into jq, scripts, or AI agents
  -h, --help                         Print help

Examples:
  transcriptex tiktok https://www.tiktok.com/@cuenta/video/123 -o ./tiktok
  transcriptex tiktok URL1 URL2 --json
  transcriptex tiktok https://www.tiktok.com/@cuenta --top 5 --scan 40
  transcriptex https://www.tiktok.com/@cuenta/video/123        (atajo)

Salida por video: <output>/@cuenta/AAAA-MM-DD_id/ con RESUMEN.md, analisis.json, metadata.json,
transcripcion.*, frames/ (+ contact_sheet.jpg), frames.json, comentarios.json y comentarios.md.
Sin navegador ni inicio de sesión: página pública, API pública de comentarios y yt-dlp.

Exit codes:
  0  todo OK
  1  error fatal
  2  algún link falló
```

## transcriptex transcribe

```text
Transcribe media files or video URLs (subtitles first, local ASR fallback).

Usage: transcriptex transcribe [OPTIONS] <INPUT_PATH>...

Arguments:
  <INPUT_PATH>...  One or more local media files or video URLs; reuses one ASR model

Options:
  -o, --output <OUTPUT>                Output directory. Default: same folder as a local input file,
                                       or the current directory for a URL [env:
                                       TRANSCRIPTEX_TRANSCRIBE_OUTPUT=] [default: ""]
      --format <FORMAT>                Output format: txt = clean plain text; srt / vtt = subtitles;
                                       json = segment data [default: txt] [possible values: txt,
                                       srt, vtt, json]
      --model <MODEL>                  Whisper model: tiny, base, small, medium, large-v2, large-v3,
                                       large-v3-turbo (or *-q5_0 variants, or a .bin path) [env:
                                       TRANSCRIPTEX_MODEL=] [default: large-v3-turbo]
      --device <DEVICE>                Inference device (auto uses the compiled GPU backend if
                                       available) [env: TRANSCRIPTEX_DEVICE=] [default: auto]
                                       [possible values: auto, cuda, cpu]
      --compute-type <COMPUTE_TYPE>    Accepted for compatibility (whisper.cpp picks the precision
                                       from the model file) [default: auto]
      --language <LANGUAGE>            Language code, e.g. 'es' or 'en' (default: auto-detect) [env:
                                       TRANSCRIPTEX_LANGUAGE=] [default: ""]
      --beam-size <BEAM_SIZE>          Beam search size (default: 1) [env: TRANSCRIPTEX_BEAM_SIZE=]
                                       [default: 1]
      --verbose                        Enable verbose output
      --cookies <COOKIES>              Path to a cookies.txt file (Netscape format). Default: stored
                                       cookies from 'transcriptex cookies' [env:
                                       TRANSCRIPTEX_COOKIES=] [default: ""]
      --source <SOURCE>                URL source: auto prefers existing subtitles, subtitles never
                                       runs ASR, asr forces recognition [default: auto] [possible
                                       values: auto, subtitles, asr]
      --lang-priority <LANG_PRIORITY>  Subtitle language preferences, comma-separated (default:
                                       --language or es,en) [default: ""]
      --batch-size <BATCH_SIZE>        Accepted for compatibility; must be nonnegative [default: 0]
      --no-vad                         Disable silence filtering (VAD)
      --quiet                          Suppress the human-readable summary printed at the end.
                                       Diagnostics go to stderr with --json; stdout contains only
                                       the JSON report
      --json                           Print a machine-readable JSON report to stdout instead of the
                                       human-readable summary. Exit codes remain identical. Useful
                                       for piping into jq, scripts, or AI agents
  -h, --help                           Print help

Examples:
  transcriptex transcribe video.mp4
  transcriptex transcribe audio.mp3 --format srt --language es
  transcriptex transcribe "https://www.youtube.com/watch?v=VIDEO_ID" --format json --json
  transcriptex transcribe a.mp4 b.mp3 c.wav -o ./transcripts
  transcriptex transcribe "https://www.youtube.com/watch?v=ID" --source subtitles

Notes:
  URLs prefer existing subtitles (--source auto); --source subtitles never runs ASR;
  --source asr forces local recognition. Several inputs reuse one loaded model.
  --batch-size and --compute-type are accepted for compatibility (whisper.cpp decodes sequentially).

Exit codes:
  0  every input transcribed
  1  fatal error (single input failed, bad arguments)
  2  several inputs and at least one failed
```

## transcriptex run

```text
Export transcripts from all videos in a YouTube channel, organized by playlists, without using the
official YouTube API. Reads the channel's uploads playlist (UU...) for every video and per-playlist
endpoints in parallel, then writes one .txt file per video into the matching playlist folder. Videos
in multiple playlists are physically copied into each.

Usage: transcriptex run [OPTIONS] <CHANNEL_URL>

Arguments:
  <CHANNEL_URL>
          YouTube channel URL. Accepts @handle (https://www.youtube.com/@mkbhd), /channel/UCxxxxx,
          or /c/Name or /user/Name forms

Options:
  -o, --output <OUTPUT>
          Output root directory; the channel folder is created inside it (default: ./output)
          
          [env: TRANSCRIPTEX_RUN_OUTPUT=]
          [default: output]

      --lang-priority <LANG_PRIORITY>
          Comma-separated ISO 639-1 language preference in priority order (default: es,en).
          Examples: 'en', 'es,en,fr', 'pt-BR,en'. Manual tracks are tried first, then auto-generated
          
          [default: es,en]

      --tabs <TABS>
          Comma-separated channel tabs to use as a fallback when the uploads playlist is
          unavailable. Available: videos, shorts, streams, playlists (default:
          videos,shorts,streams)
          
          [default: videos,shorts,streams]

      --retries <RETRIES>
          Retry attempts for metadata/subtitle retrieval (default: 2)
          
          [default: 2]

      --timeout <TIMEOUT>
          Network timeout in seconds (default: 30)
          
          [default: 30]

      --sleep <SLEEP>
          Sleep seconds between videos — useful to avoid rate-limits (default: 0)
          
          [default: 0]

      --force
          Regenerate transcript files even if they already exist on disk

      --verbose
          Enable yt-dlp verbose output (very chatty)

      --cookies <COOKIES>
          Path to a cookies.txt file (Netscape format) for authenticated indexing/downloading of
          members-only, age-restricted, or private videos. If not provided, transcriptex will use
          stored cookies from 'transcriptex cookies'. Empty = no cookies.
          
          [env: TRANSCRIPTEX_COOKIES=]
          [default: ""]

      --quiet
          Suppress the human-readable summary printed at the end. Diagnostics go to stderr with
          --json; stdout contains only the JSON report

      --json
          Print a machine-readable JSON report to stdout instead of the human-readable summary. Exit
          codes remain identical. Useful for piping into jq, scripts, or AI agents

  -h, --help
          Print help (see a summary with '-h')

Examples:
  transcriptex run "https://www.youtube.com/@mkbhd" -o ./output
  transcriptex run "https://www.youtube.com/@mkbhd" --lang-priority en,es --retries 3
  transcriptex run "https://www.youtube.com/@mkbhd" --cookies cookies.txt
  transcriptex run "https://www.youtube.com/channel/UCxxxxx" --force

Exit codes:
  0  every video processed successfully
  1  fatal error
  2  some videos failed (see video_index.csv error column)
```

## transcriptex scan

```text
Scan a YouTube channel (or a previously-exported channel folder) and report transcript coverage. In
URL mode, discovers the channel via the uploads playlist (UU...) and every named playlist, then
cross-references with transcript files on disk. In folder mode, reuses the existing
_meta/video_index.csv without making any network call. Writes _meta/channel_status.json with a
machine-readable snapshot.

Usage: transcriptex scan [OPTIONS] <CHANNEL_URL_OR_DIR>

Arguments:
  <CHANNEL_URL_OR_DIR>
          YouTube channel URL or local path to a channel folder

Options:
  -o, --output <OUTPUT>
          Output root directory for URL mode (default: ./output)
          
          [env: TRANSCRIPTEX_RUN_OUTPUT=]
          [default: output]

      --cookies <COOKIES>
          Path to a cookies.txt file (Netscape format) for authenticated indexing/downloading of
          members-only, age-restricted, or private videos. If not provided, transcriptex will use
          stored cookies from 'transcriptex cookies'. Empty = no cookies.
          
          [env: TRANSCRIPTEX_COOKIES=]
          [default: ""]

      --no-interactive
          Print the summary and exit (no terminal menu). Use in CI / non-TTY environments

      --page-size <PAGE_SIZE>
          Number of videos per page in the interactive browser (default: 20)
          
          [default: 20]

      --quiet
          Suppress the human-readable summary printed at the end. Diagnostics go to stderr with
          --json; stdout contains only the JSON report

      --json
          Print a machine-readable JSON report to stdout instead of the human-readable summary. Exit
          codes remain identical. Useful for piping into jq, scripts, or AI agents

  -h, --help
          Print help (see a summary with '-h')

Examples:
  transcriptex scan "https://www.youtube.com/@mkbhd" --no-interactive -o ./output
  transcriptex scan "output/My Channel" --no-interactive
  transcriptex scan "https://www.youtube.com/@mkbhd" -o ./output
  transcriptex scan "https://www.youtube.com/@mkbhd" --cookies cookies.txt

Modes:
  URL mode   discovers the channel, fetches the uploads playlist (UU...)
             and every named playlist, then cross-references with disk.
  folder     reuses an existing _meta/video_index.csv (no network call).

Exit codes:
  0  every video already has a transcript on disk
  1  fatal error
  2  at least one video is pending (no transcript on disk)
```

## transcriptex audit

```text
Audit a previously-exported channel output folder. Compares the _meta/video_index.csv against
transcript .txt files on disk, reports videos indexed without a transcript, transcript files not in
the index (orphans), and duplicate transcript IDs. Optionally renames legacy files named only by
VIDEO_ID to 'Title [VIDEO_ID].txt'.

Usage: transcriptex audit [OPTIONS] <CHANNEL_DIR>

Arguments:
  <CHANNEL_DIR>
          Path to channel output folder (e.g. output/My Channel). Must contain _meta/video_index.csv

Options:
      --max-rows <MAX_ROWS>
          Max missing rows to print in the console summary (default: 10)
          
          [default: 10]

      --no-write-files
          Do not write audit_report.json / *.csv files into _meta

      --rename-legacy
          Rename legacy transcript files named only by VIDEO_ID into 'Title [VIDEO_ID].txt'

      --quiet
          Suppress the human-readable summary printed at the end. Diagnostics go to stderr with
          --json; stdout contains only the JSON report

      --json
          Print a machine-readable JSON report to stdout instead of the human-readable summary. Exit
          codes remain identical. Useful for piping into jq, scripts, or AI agents

  -h, --help
          Print help (see a summary with '-h')

Examples:
  transcriptex audit "output/My Channel"
  transcriptex audit "output/My Channel" --max-rows 25
  transcriptex audit "output/My Channel" --rename-legacy --no-write-files

Exit codes:
  0  index matches the transcripts on disk
  1  fatal error (no _meta/video_index.csv found)
  2  at least one indexed video is missing its transcript
```

## transcriptex search

```text
Search across the metadata and text of every transcript in a channel output folder. Results are
ranked with phrase/token weights per field (video_id highest, transcript lowest) and can optionally
be exported to a folder and/or zipped.

Usage: transcriptex search [OPTIONS] <CHANNEL_DIR> <QUERY>

Arguments:
  <CHANNEL_DIR>
          Path to channel output folder (e.g. output/My Channel)

  <QUERY>
          Search query — keyword, phrase, regex (with --regex), or exact video ID

Options:
      --fields <FIELDS>
          Comma-separated fields to search across. Available: title, playlist, video_id, transcript
          (default: title,playlist,video_id,transcript)
          
          [default: title,playlist,video_id,transcript]

      --status <STATUS>
          Comma-separated status filter. Available: ok, existing, no_subtitles, no_text, failed.
          Empty = all statuses
          
          [default: ""]

      --top <TOP>
          Maximum results shown on the console (default: 25)
          
          [default: 25]

      --match-all
          Require every query token to match (AND logic, default: OR)

      --regex
          Treat the query as a Python regular expression

      --case-sensitive
          Case-sensitive matching (default: case-insensitive)

      --snippet-len <SNIPPET_LEN>
          Character length of transcript match snippets (default: 140)
          
          [default: 140]

      --save-csv
          Write a CSV of the top results into _meta/

      --export-dir <EXPORT_DIR>
          Directory to copy matched transcript files into (default: <channel>/_exports/search_<ts>)
          
          [default: ""]

      --export-top <EXPORT_TOP>
          Export the top N results (default: 0 = no export)
          
          [default: 0]

      --export-all
          Export every result shown on the console

      --export-ids <EXPORT_IDS>
          Export by specific video IDs (comma-separated)
          
          [default: ""]

      --export-indices <EXPORT_INDICES>
          Export by result indices shown on the console (comma-separated, 1-based)
          
          [default: ""]

      --zip
          Create a ZIP archive of the exported files

      --quiet
          Suppress the human-readable summary printed at the end. Diagnostics go to stderr with
          --json; stdout contains only the JSON report

      --json
          Print a machine-readable JSON report to stdout instead of the human-readable summary. Exit
          codes remain identical. Useful for piping into jq, scripts, or AI agents

  -h, --help
          Print help (see a summary with '-h')

Examples:
  transcriptex search "output/My Channel" "inteligencia artificial"
  transcriptex search "output/My Channel" "quijote" --fields title,transcript --match-all
  transcriptex search "output/My Channel" "cervantes" --export-top 10 --export-dir ./results
  transcriptex search "output/My Channel" "regex.*pattern" --regex --top 5

Exit codes:
  0  at least one match found
  1  fatal error
  2  zero matches
```

## transcriptex asr

```text
Read _meta/video_index.csv, download audio for every video with status='no_subtitles' (or 'failed'
with --include-failed), transcribe them locally with Whisper (whisper.cpp), and write .txt files.
The CSV is updated incrementally after each video (crash-safe and resumable). Re-running the same
command skips completed transcripts automatically. Writes _meta/asr_progress.json during long
batches.

Usage: transcriptex asr [OPTIONS] <CHANNEL_DIR>

Arguments:
  <CHANNEL_DIR>
          Path to channel output folder (e.g. output/My Channel). Must contain _meta/video_index.csv

Options:
      --model <MODEL>
          Whisper model name. Available: tiny, base, small, medium, large-v2, large-v3,
          large-v3-turbo (default: large-v3-turbo). Larger = better quality, slower. Quantized
          whisper.cpp variants (e.g. large-v3-turbo-q5_0) or a path to a ggml .bin also work
          
          [env: TRANSCRIPTEX_MODEL=]
          [default: large-v3-turbo]

      --device <DEVICE>
          Inference device (default: cuda). Falls back to cpu if no GPU backend is available
          
          [env: TRANSCRIPTEX_DEVICE=]
          [default: cuda]
          [possible values: auto, cuda, cpu]

      --compute-type <COMPUTE_TYPE>
          Model quantization (default: float16). Accepted for compatibility; whisper.cpp picks the
          precision from the model file (use a -q5_0/-q8_0 model to save memory)
          
          [default: float16]
          [possible values: float16, int8_float16, int8, float32]

      --language <LANGUAGE>
          Language code for transcription (default: es). Use '' for auto-detect
          
          [env: TRANSCRIPTEX_LANGUAGE=]
          [default: es]

      --beam-size <BEAM_SIZE>
          Beam search size. 1 (default) is fastest and works great with large-v3-turbo; raise to 5
          only if you need max quality
          
          [env: TRANSCRIPTEX_BEAM_SIZE=]
          [default: 1]

      --batch-size <BATCH_SIZE>
          Batched-inference chunk size (default: 16). Accepted for compatibility; whisper.cpp
          transcribes sequentially
          
          [default: 16]

      --force
          Re-transcribe even if a transcript file already exists

      --limit <LIMIT>
          Max number of videos to process (default: 0 = no limit)
          
          [default: 0]

      --sleep <SLEEP>
          Seconds to wait between videos. Small values keep it fast; raise to 5-10 only if you hit
          rate limits (default: 2)
          
          [default: 2]

      --rate-limit-wait <RATE_LIMIT_WAIT>
          Base backoff (seconds) when YouTube rate-limits the session. Doubles on each retry, then
          the run aborts cleanly so you can resume later (default: 60)
          
          [default: 60]

      --max-rate-limit-waits <MAX_RATE_LIMIT_WAITS>
          Backoff retries before aborting the run on persistent rate limits (default: 3)
          
          [default: 3]

      --download-workers <DOWNLOAD_WORKERS>
          Parallel download threads prefetching audio into a buffer queue while the GPU transcribes
          (default: 4). Raise to 6 if GPU still has idle gaps; lower to 2 if YouTube rate-limits
          
          [default: 4]

      --retries <RETRIES>
          Retry attempts per video when transcription fails transiently (default: 2)
          
          [default: 2]

      --include-failed
          Also retry videos with status 'failed' (not just 'no_subtitles')

      --verbose
          Enable verbose yt-dlp output during audio download

      --cookies <COOKIES>
          Path to a cookies.txt file (Netscape format) for authenticated indexing/downloading of
          members-only, age-restricted, or private videos. If not provided, transcriptex will use
          stored cookies from 'transcriptex cookies'. Empty = no cookies.
          
          [env: TRANSCRIPTEX_COOKIES=]
          [default: ""]

      --quiet
          Suppress the human-readable summary printed at the end. Diagnostics go to stderr with
          --json; stdout contains only the JSON report

      --json
          Print a machine-readable JSON report to stdout instead of the human-readable summary. Exit
          codes remain identical. Useful for piping into jq, scripts, or AI agents

  -h, --help
          Print help (see a summary with '-h')

Examples:
  transcriptex asr "output/My Channel" --device cuda --language es
  transcriptex asr "output/My Channel" --download-workers 3   # prefetch while GPU works
  transcriptex asr "output/My Channel" --batch-size 16        # accepted for compatibility
  transcriptex asr "output/My Channel" --include-failed --cookies cookies.txt

Speed & rate limits:
  - GPU inference (whisper.cpp) + compressed audio (no WAV) = much faster.
  - Public videos download WITHOUT cookies on purpose: account cookies
    make YouTube rate-limit/ban far more aggressively. Use --cookies or
    --include-failed only for private/members content.
  - On rate limit the run backs off, then stops cleanly. Re-run the same
    command later to resume (already-done videos are skipped).

Exit codes:
  0  every targeted video processed successfully
  1  fatal error (no _meta/video_index.csv found)
  2  one or more videos failed, or run stopped/interrupted (progress saved)
```

## transcriptex realtime

```text
Live system/microphone transcription on Linux, Windows or macOS.

Usage: transcriptex realtime [OPTIONS]

Options:
      --model <MODEL>
          Whisper model name (default: large-v3-turbo) [env: TRANSCRIPTEX_MODEL=] [default:
          large-v3-turbo]
      --device <DEVICE>
          Inference device (default: auto — GPU backend when compiled in) [env:
          TRANSCRIPTEX_DEVICE=] [default: auto] [possible values: auto, cuda, cpu]
      --compute-type <COMPUTE_TYPE>
          Accepted for compatibility; whisper.cpp picks its own precision [default: auto]
      --language <LANGUAGE>
          Language code (default: auto-detect) [env: TRANSCRIPTEX_LANGUAGE=] [default: ""]
      --beam-size <BEAM_SIZE>
          Beam search size (default: 1 — fastest for live use) [env: TRANSCRIPTEX_BEAM_SIZE=]
          [default: 1]
      --chunk-duration <CHUNK_DURATION>
          Partial-preview interval (default: 3.0 s) [default: 3]
      --process <PROCESS>
          Windows application loopback by process name (not supported in this build) [default: ""]
      --list-devices
          List PulseAudio/PipeWire sources on Linux, WASAPI/CoreAudio devices on Windows/macOS
      --device-index <DEVICE_INDEX>
          Windows/macOS: select the system-audio device by index (see --list-devices) [default: -1]
      --source <SOURCE>
          System-audio source: PulseAudio source name/index (Linux), device name substring
          (Windows/macOS) [default: @DEFAULT_MONITOR@]
      --microphone <MICROPHONE>
          Optional microphone source (@DEFAULT_SOURCE@ = default input), captured separately
          [default: ""]
      --monitor-stream <MONITOR_STREAM>
          Linux sink-input index to isolate application audio [default: -1]
      --output <OUTPUT>
          UTF-8 TXT output, appended and flushed continuously (required on Linux) [default: ""]
      --max-segment-duration <MAX_SEGMENT_DURATION>
          Maximum speech segment before an overlapping cut (default: 15 s) [default: 15]
      --silence-duration <SILENCE_DURATION>
          Pause needed to confirm a segment (default: 0.6 s) [default: 0.6]
      --silence-threshold <SILENCE_THRESHOLD>
          RMS threshold for pause detection (default: 0.002) [default: 0.002]
      --overlap-duration <OVERLAP_DURATION>
          Audio retained across forced cuts (default: 1 s) [default: 1]
      --no-preview
          Only print confirmed segments, reducing GPU work
      --no-finalize
          Skip full-recording transcription on stop; temporary audio is not retained
      --record-audio
          Retain per-source WAV files beside the TXT (otherwise temporary audio is removed)
      --queue-seconds <QUEUE_SECONDS>
          Maximum queued audio per source; fail explicitly on overflow (default: 30 s) [default: 30]
  -h, --help
          Print help

Examples:
  transcriptex realtime --output reunion.txt
  transcriptex realtime --model medium --language es --chunk-duration 3.0 --output live.txt
  transcriptex realtime --list-devices
  transcriptex realtime --microphone @DEFAULT_SOURCE@ --output live.txt
  transcriptex realtime --monitor-stream 737 --output meet.txt      (Linux)
  transcriptex realtime --source BlackHole --output live.txt        (macOS)

Notes:
  - Linux: PulseAudio/PipeWire (parec); Windows: WASAPI loopback; macOS: input devices.
  - macOS cannot capture system audio directly: install a virtual loopback device
    (e.g. BlackHole) and select it with --source NAME.
  - Linux requires --output; on Windows/macOS it defaults to ./transcriptex-live-<time>.txt.
  - Partial previews are console-only; the TXT holds confirmed segments.
  - A full-recording transcript (.final.txt) is generated on Ctrl+C unless --no-finalize.
  - Press Ctrl+C to stop (a second Ctrl+C exits immediately).

Exit codes:
  0  capture stopped cleanly
  1  capture or final transcription error
```

## transcriptex cookies

```text
Extract YouTube cookies from your browser using yt-dlp's built-in cookie extraction. Cookies are
saved persistently and used automatically by all subcommands that download from YouTube.

Usage: transcriptex cookies [OPTIONS]

Options:
      --status
          Show current cookie configuration and exit

      --remove
          Delete stored cookies

  -h, --help
          Print help (see a summary with '-h')

Examples:
  transcriptex cookies
  transcriptex cookies --status
  transcriptex cookies --remove

Exit codes:
  0  cookies configured successfully
  1  fatal error (no browsers found, extraction failed)
```

## transcriptex config

```text
Show or edit persistent defaults (config.toml): language, model, device, output folders…

Usage: transcriptex config [OPTIONS] [ACTION] [KEY] [VALUE]

Arguments:
  [ACTION]  Acción: show, keys, path, init, get, set, unset [default: show] [possible values: show,
            keys, path, init, get, set, unset]
  [KEY]     Clave (para get/set/unset)
  [VALUE]   Valor (para set)

Options:
      --json  Imprimir como JSON
  -h, --help  Print help

Examples:
  transcriptex config init                       # crea config.toml con plantilla comentada
  transcriptex config set language es
  transcriptex config set video_output ~/Videos/transcriptex
  transcriptex config show --json                # valores efectivos y de dónde salen
  transcriptex config keys
  transcriptex config path

Precedencia: flag de la CLI > variable TRANSCRIPTEX_<CLAVE> > config.toml > valor por defecto.

Exit codes:
  0  OK
  1  clave inválida o error de escritura
```

## transcriptex doctor

```text
Show versions of the binary, managed tools, models and the compiled GPU backend.

Usage: transcriptex doctor [OPTIONS]

Options:
      --json  Print the report as JSON
  -h, --help  Print help

Examples:
  transcriptex doctor
  transcriptex doctor --json

Exit codes:
  0  always
```

## transcriptex setup

```text
Download yt-dlp, ffmpeg, the Whisper model, VAD and OCR models ahead of time.

Usage: transcriptex setup [OPTIONS]

Options:
      --model <MODEL>  Whisper model to download (default: auto = large-v3-turbo with GPU,
                       large-v3-turbo-q5_0 on CPU) [default: auto]
      --no-ocr         Skip the OCR models (only needed by `tiktok`)
      --update         Force a fresh download of yt-dlp (fixes most YouTube/TikTok extraction
                       errors)
      --quiet          Suppress the human-readable summary printed at the end. Diagnostics go to
                       stderr with --json; stdout contains only the JSON report
      --json           Print a machine-readable JSON report to stdout instead of the human-readable
                       summary. Exit codes remain identical. Useful for piping into jq, scripts, or
                       AI agents
  -h, --help           Print help

Examples:
  transcriptex setup
  transcriptex setup --model small --no-ocr
  transcriptex setup --update

Exit codes:
  0  everything ready
  2  some component could not be prepared
```
