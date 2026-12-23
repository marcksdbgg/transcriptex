# `tiktok`: análisis de videos, carruseles y perfiles de TikTok

```bash
transcriptex tiktok "https://www.tiktok.com/@cuenta/video/7718543879510838536"
transcriptex "https://www.tiktok.com/@cuenta/video/7718543879510838536"     # atajo
transcriptex tiktok URL1 URL2 --json
transcriptex tiktok "https://www.tiktok.com/@cuenta" --top 5 --scan 40       # 5 más vistos de los 40 últimos
```

Acepta videos, carruseles (`/photo/`), perfiles y links cortos (`vm.tiktok.com`, `vt.tiktok.com`, `/t/`), incluida la arroba de ancho completo `＠`. No usa navegador, no inicia sesión y no usa cookies.

## Qué entrega

Carpeta `<salida>/@cuenta/AAAA-MM-DD_id/` (por defecto `output/tiktok/…`):

| Archivo | Contenido |
|---|---|
| `RESUMEN.md` | Números, autor, descripción y hashtags, datos detectados, texto oficial en pantalla, cuadros clave, transcripción y resumen de comentarios |
| `analisis.json` | Todo junto |
| `metadata.json` | Autor (usuario, nombre, id, seguidores, siguiendo, likes totales, videos, bio, contactos de la bio, verificado, vendedor), descripción, hashtags, fecha (hora de Lima), duración, vistas, likes, comentarios, compartidos, guardados, música, ubicación, texto oficial en pantalla (`on_screen_text_tiktok`), si es anuncio o contenido con IA, fuentes usadas |
| `transcripcion.txt` / `.srt` / `.json` | Transcripción con tiempos |
| `frames/` + `contact_sheet.jpg` + `frames.json` | Cuadros clave con OCR (en carruseles, cada foto) |
| `comentarios.json` / `comentarios.md` | Todos los comentarios y respuestas en árbol cronológico: autor, fecha, likes, si es del creador, si el creador respondió o dio like, fijado, a quién responde cada respuesta, categorías |

`<salida>/indice.md` es la tabla de todos los videos analizados. En modo perfil, `@cuenta/perfil.json` guarda los videos revisados con sus vistas.

## Resumen de comentarios

Cuenta los mensajes de clientes por categoría (puede caer en varias):

| Categoría | Detecta, por ejemplo |
|---|---|
| `precio` | precio, cuánto, cuesta, a cómo, S/, soles |
| `catalogo` | catálogo, lista, modelos, más fotos, stock, colores |
| `unidad_o_minimo` | por unidad, solo 1, mínimo, por mayor, docena, caja, cajón, piezas |
| `envio_provincia` | envío, mandan, provincia, delivery, Shalom, Olva, agencia, ciudades del Perú |
| `direccion` | dirección, ubicación, dónde, tienda, galería, stand, Gamarra, Mesa Redonda |
| `contacto_whatsapp` | WhatsApp, wsp, número, celular, inbox, privado, un número 9XXXXXXXX |
| `interes_compra` | quiero, me interesa, pedido, comprar, separar, necesito |

Además informa:
- preguntas de primer nivel y cuántas quedaron **sin respuesta del creador**, con la lista ordenada por likes;
- qué responde el creador;
- comentarios con más likes;
- actividad por día;
- personas distintas.

## Opciones

| Opción | Defecto | Descripción |
|---|---|---|
| `-o, --output` | `output/tiktok` (`tiktok_output`) | Carpeta raíz |
| `--max-frames` | `12` (`max_frames`) | Cuadros clave |
| `--sample-fps` | `2` | Muestras por segundo para buscar cuadros |
| `--top` / `--scan` | `5` / `30` | Perfiles: cuántos de los más vistos, entre cuántos recientes |
| `--max-comments` | `0` (todos) | Límite de comentarios de primer nivel |
| `--no-replies`, `--no-comments`, `--no-frames`, `--no-transcribe` | | Omitir partes |
| `--keep-video` | | Guardar `video.mp4` |
| `--language` | `es` (`language`) | Idioma del audio |
| `--model`, `--device`, `--beam-size` | | Whisper |
| `--json`, `--quiet`, `--verbose` | | |

## Cómo funciona

- **Metadatos:** JSON público de la página del video. El texto que el creador escribe sobre el video (`stickersOnItem`) es exacto; el OCR lo complementa con lo que aparece en la imagen.
- **Comentarios:** API web pública de comentarios y respuestas. Como la API repite o recorta páginas, se hacen varias pasadas y se unen por `cid`.
- **Video:** yt-dlp en H.264. ffmpeg toma los cuadros, ocrs hace el OCR y whisper.cpp transcribe. Las tres tareas lentas corren en paralelo: ~15 s por video de 1 min con GPU.

## Límites

- **Enlace de la bio:** la página de perfil está protegida y no se esquiva. Sí se detectan teléfonos, URLs y correos escritos en la bio.
- **Comentarios ocultos o borrados:** TikTok los cuenta, pero no los muestra (por ejemplo, 182 obtenidos de 212 reportados).
- **Carruseles:** no se transcriben (solo tienen música); cada foto pasa por OCR.
- **Videos privados:** no son accesibles.
