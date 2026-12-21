---
name: transcriptex
description: Transcribir audio/video local, links de YouTube o TikTok, exportar canales de YouTube, buscar en transcripciones, capturar reuniones en vivo y analizar TikTok (metadatos, transcripción, cuadros con OCR, comentarios en árbol) con la herramienta local transcriptex. Úsala para cualquier tarea de voz a texto o análisis de TikTok en esta máquina.
---

# transcriptex

Binario autónomo en Rust (`command -v transcriptex`; `transcriptex --version` debe dar 1.x).
Descarga solo sus modelos y herramientas (yt-dlp, ffmpeg) y registra sus versiones en `transcriptex doctor`.
No usa Python ni APIs en la nube, y no inicia sesión en nada.

## TikTok (cualquier link de tiktok.com / vm.tiktok.com)

Ejecuta (todos los links en una llamada):

```bash
transcriptex tiktok "LINK" [más links o un perfil] -o OUTPUT_DIR --json
```

Por video se crea `OUTPUT_DIR/@cuenta/AAAA-MM-DD_id/` con:
- `RESUMEN.md` y `analisis.json`;
- `metadata.json`;
- `transcripcion.txt|srt|json`;
- `frames/` (cuadros + `contact_sheet.jpg`) y `frames.json` (OCR);
- `comentarios.json|md` (árbol cronológico con resumen de intención y preguntas sin respuesta del creador).

Lee `RESUMEN.md` y mira `contact_sheet.jpg`. Perfil: `--top N --scan M`.
Responde por video: números, autor (seguidores, bio, WhatsApp/RUC), qué muestra (precios en pantalla con su
segundo), qué dice, comentarios (categorías y preguntas sin respuesta del creador) y hallazgos accionables.
No inventes datos: el enlace de la bio y los comentarios ocultos no son obtenibles sin navegador.

## Transcribir

```bash
transcriptex transcribe "INPUT" [más inputs] --language es --format json --json -o OUTPUT_DIR
```

- `--json` imprime un reporte; el texto queda en `report.output_file` (o en `report.results[].output_file` si hay varios inputs).
- Las URLs usan primero los subtítulos existentes (`--source auto`). `--source asr` fuerza el reconocimiento local; `--source subtitles` nunca descarga audio.
- Revisa el código de salida y `success`. Con varios inputs, exit 2 significa que al menos uno falló.

## YouTube

- `run URL --json -o DIR`: subtítulos de todo un canal.
- `asr DIR --json`: ASR para los videos sin subtítulos.
- `scan DIR --no-interactive --json`, `audit DIR --json`, `search DIR "consulta" --json`.

Respeta el alcance pedido: no descargues un canal entero por un solo link.

## Reuniones en vivo (con autorización)

```bash
transcriptex realtime --list-devices
transcriptex realtime --language es --output OUT/reunion.txt
```

- Detén con Ctrl+C (SIGINT) y espera a que termine: genera `reunion.final.txt` con una pasada sobre el audio completo.
- En Linux, `--monitor-stream N` aísla una sola aplicación.

## Problemas

- Fallos de descarga: `transcriptex setup --update` actualiza yt-dlp.
- `transcriptex doctor --json` muestra la GPU compilada (cuda/vulkan/metal/cpu), las herramientas y los modelos.
- No ejecutes `transcriptex cookies` sin que el usuario lo pida.
