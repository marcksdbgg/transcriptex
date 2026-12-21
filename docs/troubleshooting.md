# Problemas frecuentes

Antes que nada: `transcriptex doctor` muestra la versión, el backend de GPU compilado, las herramientas gestionadas (con versión y fecha) y los modelos descargados. Con `--json` se puede adjuntar a un reporte.

| Síntoma | Causa | Solución |
|---|---|---|
| `Illegal instruction` / «instrucción ilegal» / código de salida 132 al transcribir | Binario 1.0.0: se compiló para el procesador de GitHub (AVX-512) | Instala 1.0.1 o posterior. Los instaladores siempre toman la última versión. |
| La variante `cuda` no arranca (código 127, `libcublas.so.12: cannot open`) | Esta variante usa CUDA 12 y el equipo no la tiene (o tiene otra versión, como CUDA 13) | Usa la variante `vulkan` (`TRANSCRIPTEX_VARIANT=vulkan`), instala el runtime CUDA 12, o compila con `--features cuda` contra tu CUDA. |
| `[WARN] GPU no disponible …; se usa CPU` | Faltan el driver o las librerías de la GPU | Revisa el driver. En Linux con Vulkan, el paquete `libvulkan1` (o `vulkan-icd-loader`). |
| YouTube: `Requested format is not available`, `Sign in to confirm you're not a bot`, errores de extracción | yt-dlp desactualizado, o YouTube bloquea la IP | `transcriptex setup --update` renueva yt-dlp. Para videos que piden sesión, usa `transcriptex cookies`. |
| YouTube: `HTTP Error 429` / rate limited | Demasiadas peticiones seguidas | Espera; `asr` reintenta con pausas (`--max-rate-limit-waits`), y vuelve a lanzar `run`, que retoma desde el índice. |
| TikTok: `sin JSON de la página` en Avisos | TikTok devolvió la página de verificación (WAF) | Reintenta más tarde. El video y la transcripción igual se obtienen con yt-dlp; faltan seguidores, bio y el texto oficial en pantalla. |
| TikTok: menos comentarios que el total | TikTok cuenta comentarios ocultos o borrados que no muestra | Es normal; el resumen indica los obtenidos y los reportados. |
| TikTok: el OCR lee mal un precio | Letras estilizadas o cuadro con movimiento | Mira `frames/contact_sheet.jpg`. El texto oficial («Texto en pantalla (oficial de TikTok)») es exacto cuando existe. |
| La transcripción es «¡Suscríbete al canal!» u otra frase repetida | Audio vacío, ilegible o solo música | Revisa que el archivo tenga voz. Prueba con `--no-vad` o `--language`. Los videos con HE-AAC se decodifican con ffmpeg desde 1.0.0. |
| `realtime` en Linux: `Audio source not found` | El nombre de la fuente no existe | Revisa `transcriptex realtime --list-devices`. Para una sola app, usa `pactl list short sink-inputs` y `--monitor-stream N`. |
| `realtime` en macOS no capta el audio del sistema | macOS no permite capturar la salida directamente | Instala un dispositivo virtual (BlackHole) y usa `--source BlackHole`. |
| Windows: la consola muestra caracteres raros | Código de página antiguo | transcriptex activa UTF-8 al iniciar. Si persiste, usa Windows Terminal. |
| Descargas de modelos lentas o detrás de un proxy | Red | Configura `HTTPS_PROXY` o copia los modelos a la carpeta `models/` de los datos (ver `doctor`). |

## Carpetas y reinstalación limpia

- **Datos (modelos y herramientas):** está en `transcriptex doctor` → `data_dir`. Borrarla obliga a descargar todo de nuevo.
- **Cookies:** `transcriptex cookies --status` indica dónde están y `--remove` las borra.
- **Instalación portátil:** con `TRANSCRIPTEX_HOME=/ruta`, todo queda en esa carpeta.

## Reportar un problema

Incluye:
- la salida de `transcriptex doctor --json`;
- el comando exacto;
- el JSON del error: con `--json`, la clave `error`/`error_type`.
