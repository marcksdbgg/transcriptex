# Uso desde agentes (Claude, Codex, scripts)

transcriptex está pensado para usarse sin intervención humana:
- **un JSON por ejecución** y códigos de salida estables;
- **sin preguntas interactivas**: solo `cookies` y `scan` sin `--no-interactive` preguntan;
- **sin login** y sin dependencias que instalar.

## Contrato

- Con `--json`, stdout lleva **un único documento JSON**; el progreso y los diagnósticos van a stderr.
  - Si todo salió bien: `{"command", "success", "exit_code", "report"}`.
  - Si hubo error: `{"command", "success": false, "exit_code", "error", "error_type"}`. `error_type` toma valores como `ValueError`, `FileNotFoundError`, `RuntimeError` o `KeyboardInterrupt`.
- **Códigos de salida:** `0` OK, `1` error fatal, `2` terminó con avisos (algún ítem falló, sin coincidencias, pendientes), `130` interrumpido.
- **Rutas:** los reportes devuelven rutas **absolutas** a los archivos generados.
- `--quiet` quita el resumen humano. `realtime` y `cookies` no aceptan `--json` porque transmiten en vivo o son interactivos.

## Recetas

| Tarea | Comando | Qué leer después |
|---|---|---|
| Analizar cualquier link | `transcriptex "<link>" --json` | `report.results[].summary_md` y `analysis_json` |
| Video de YouTube (u otro sitio) | `transcriptex video URL -o DIR --json` | `results[].summary_md`, `plain_text` (`texto.txt`), `transcript_txt` |
| TikTok | `transcriptex tiktok URL -o DIR --json` | `results[].summary_md`; mira `frames/contact_sheet.jpg` |
| Solo texto de un archivo | `transcriptex transcribe f.mp4 --format txt --json` | `report.output_file` |
| Varios archivos | `transcriptex transcribe a b c --json` | `report.results[].output_file`; exit 2 si alguno falló |
| Canal completo | `transcriptex run URL -o DIR --json`, luego `asr DIR --json` | `report.output_dir`, `_meta/video_index.csv` |
| Buscar | `transcriptex search DIR "consulta" --json` | `report.results[]` |
| ¿Está listo? | `transcriptex doctor --json` | `report.gpu_backend`, `tools`, `models` |
| Preparar todo antes | `transcriptex setup --json` | `report.failed == 0` |

## Campos útiles de `video` y `tiktok` (`report.results[]`)

```text
success, id, url, author, output_dir, summary_md, analysis_json,
transcript_txt / plain_text (video), transcript_source, transcript_segments,
stats{views,likes,comments,…}, frames, comments_fetched, questions_unanswered (tiktok),
detected{precios,telefonos,codigos,ruc}, warnings[], timing{…}
```

El detalle completo está en `analisis.json` (estructura en [video.md](video.md#estructura-de-analisisjson) y [tiktok.md](tiktok.md)).

## Buenas prácticas para agentes

1. Pasa **todos los links en una sola llamada**: el modelo Whisper y el OCR se cargan una vez.
2. Lee primero `RESUMEN.md`. Abre `analisis.json` o `comentarios.json` solo si necesitas el detalle.
3. Para describir lo que muestra un video, mira `frames/contact_sheet.jpg`. El texto del OCR puede tener errores; el texto oficial de TikTok (`on_screen_text_tiktok`) no.
4. Respeta el alcance pedido: un solo link de YouTube va con `video`, no con `run`.
5. Si yt-dlp falla al extraer, ejecuta `transcriptex setup --update` y reintenta **una** vez.
6. No ejecutes `transcriptex cookies` salvo que el usuario lo pida: abre el navegador y puede cerrarlo.
7. Las tareas largas (canales, playlists, muchos links) conviene lanzarlas en segundo plano. Cada video de 1 min tarda ~15 s con GPU.
8. Configura las carpetas de salida una vez (`transcriptex config set video_output …`) en lugar de repetir `-o`.

## Skills y agentes incluidos

| Archivo en el repo | Instalar en | Para |
|---|---|---|
| `integrations/claude/skills/transcriptex/SKILL.md` | `~/.claude/skills/transcriptex/SKILL.md` | Claude Code: cualquier tarea de transcripción o análisis de links |
| `integrations/claude/agents/media-analyst.md` | `~/.claude/agents/` | Agente para cualquier link de video o archivo (YouTube, Shorts, playlists, otros sitios) |
| `integrations/claude/agents/tiktok-analyst.md` | `~/.claude/agents/` | Agente especializado en TikTok (comentarios, intención de compra) |
| `integrations/codex/transcriptex/` | `${CODEX_HOME:-~/.codex}/skills/transcriptex/` | Codex |

```bash
mkdir -p ~/.claude/agents ~/.claude/skills/transcriptex
cp integrations/claude/agents/*.md ~/.claude/agents/
cp integrations/claude/skills/transcriptex/SKILL.md ~/.claude/skills/transcriptex/
mkdir -p "${CODEX_HOME:-$HOME/.codex}/skills/transcriptex"
cp -R integrations/codex/transcriptex/. "${CODEX_HOME:-$HOME/.codex}/skills/transcriptex/"
```

Con eso, en Claude Code basta con pegar un link: la skill o el agente ejecutan transcriptex, leen el resumen y devuelven el análisis.
