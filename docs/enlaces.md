# Cualquier link o archivo: `transcriptex <link>`

Sin subcomando, transcriptex decide por el primer argumento:

| Entrada | Comando elegido | Resultado |
|---|---|---|
| `https://www.tiktok.com/@cuenta/video/…`, `/photo/…`, `vm.tiktok.com/…`, `https://www.tiktok.com/@cuenta` | `tiktok` | Carpeta de análisis por video (perfil: sus más vistos) |
| `https://www.youtube.com/@canal`, `/channel/UC…`, `/c/…`, `/user/…` (con o sin `/videos`, `/shorts`…) | `run` | Subtítulos de **todos** los videos del canal, por playlist |
| `https://www.youtube.com/watch?v=…`, `youtu.be/…`, `/shorts/…`, `/live/…` | `video` | Carpeta de análisis del video |
| `https://www.youtube.com/playlist?list=…` | `video` | Un análisis por video de la playlist (`--limit N`) |
| Cualquier otro link http(s) que soporte yt-dlp (Instagram, Facebook, X, Twitch VOD, Dailymotion, …) | `video` | Carpeta de análisis del video |
| Archivo local existente (`reunion.mp4`, `audio.m4a`, …) | `transcribe` | `reunion.txt` junto al archivo |
| Otra cosa | `run` | Compatibilidad con 0.1 |

Las opciones van después del link, igual que con el subcomando explícito:

```bash
transcriptex "https://youtu.be/ID" --source asr --language es --save-media audio --json
```

## Qué comando usar a propósito

| Quiero… | Comando |
|---|---|
| Todo sobre un video (metadatos, texto, cuadros, comentarios) | `video` / `tiktok` |
| Solo el texto de un archivo o URL, en TXT/SRT/VTT/JSON | `transcribe` |
| Todos los videos de un canal de YouTube | `run`, luego `asr` para los que no tienen subtítulos |
| Buscar dentro de lo descargado | `search` |
| Transcribir en vivo | `realtime` |

## Sitios que piden sesión

Algunos sitios exigen sesión incluso para videos públicos: Vimeo con el cliente web, Instagram según la región, y contenido privado o con restricción de edad. yt-dlp lo indica en el error (`… only works when logged-in`). Para YouTube usa `transcriptex cookies`. Para otros sitios, exporta un `cookies.txt` del navegador y pásalo con `--cookies`.
