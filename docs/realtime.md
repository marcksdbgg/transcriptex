# `realtime`: transcripción en vivo

Sirve para reuniones (Meet, Zoom, Teams), clases, transmisiones o cualquier audio que suene en el equipo, y también para el micrófono.

```bash
transcriptex realtime --list-devices                                   # fuentes disponibles
transcriptex realtime --language es --output reunion.txt               # audio del sistema
transcriptex realtime --language es --microphone @DEFAULT_SOURCE@ --output reunion.txt   # + tu micrófono
```

Detén la captura con **Ctrl+C**. Un segundo Ctrl+C sale de inmediato, sin pasada final.

## Qué entrega

| Archivo | Cuándo | Contenido |
|---|---|---|
| `reunion.txt` | Durante la captura | Solo segmentos **confirmados**, con la hora y la etiqueta de la fuente; se guarda en disco línea por línea |
| `reunion.final.txt` | Al detener (salvo con `--no-finalize`) | Transcripción del audio completo de cada fuente: mejor contexto y puntuación |
| `reunion-sourceN-XXXX.wav` | Solo con `--record-audio` | Audio de cada fuente (16 kHz, 16 bits) |

En la consola aparecen líneas `[Parcial]` provisionales; no se guardan en el TXT. `--no-preview` las desactiva y reduce el uso de GPU.

## Cómo decide qué está confirmado

- El audio se divide en frases según las pausas: `--silence-duration 0.6` s con un nivel menor a `--silence-threshold 0.002`.
- Una frase larga se corta como máximo cada `--max-segment-duration 15` s, conservando `--overlap-duration 1` s de solapamiento. Las palabras ya confirmadas se filtran por su tiempo, así que no se repiten.
- Cada `--chunk-duration 3` s se muestra una vista previa de la frase en curso.

## Por sistema operativo

### Linux (PipeWire o PulseAudio)

Requiere `parec` y `pactl`, del paquete `pulseaudio-utils` o de `pipewire-pulse`. `--output` es obligatorio.

```bash
transcriptex realtime --list-devices                                   # fuentes (índice, nombre, estado)
transcriptex realtime --source alsa_output.pci-…analog-stereo.monitor --output r.txt
```

**Aislar una sola aplicación** (por ejemplo el navegador con la reunión) sin captar el resto:

```bash
pactl list short sink-inputs                                           # busca el índice del stream
transcriptex realtime --monitor-stream 737 --microphone @DEFAULT_SOURCE@ --output r.txt
```

Si esa aplicación cierra su stream, la captura **falla a propósito**: nunca pasa a todo el audio del sistema. Vuelve a lanzarla con el índice nuevo. El nombre de la fuente se valida antes de abrir `parec`, para evitar que PipeWire grabe el micrófono por error.

### Windows

WASAPI loopback del dispositivo de salida, es decir, todo lo que suena. `--device-index N` o `--source "nombre"` eligen el dispositivo, y `--microphone` agrega el micrófono como fuente aparte. Sin `--output`, se crea `transcriptex-live-AAAAMMDD-HHMMSS.txt`. La captura por aplicación (`--process`) aún no está disponible.

### macOS

macOS no permite capturar la salida de audio directamente. Instala un dispositivo virtual como [BlackHole](https://existential.audio/blackhole/) y enruta el audio hacia él:

```bash
transcriptex realtime --source BlackHole --microphone @DEFAULT_SOURCE@ --output r.txt
```

## Opciones

| Opción | Defecto | Descripción |
|---|---|---|
| `--output` | — (obligatorio en Linux) | TXT de salida |
| `--language` | autodetectar (`language`) | Fijarlo (`es`) mejora la precisión y la velocidad |
| `--model` / `--device` / `--beam-size` | `large-v3-turbo` / `auto` / `1` | Whisper. En CPU conviene `small` o `large-v3-turbo-q5_0` |
| `--source` | `@DEFAULT_MONITOR@` | Fuente del audio del sistema |
| `--microphone` | — | `@DEFAULT_SOURCE@` o el nombre de una entrada |
| `--monitor-stream` | `-1` | Linux: índice del sink-input a aislar |
| `--device-index` | `-1` | Windows/macOS: dispositivo por índice |
| `--chunk-duration` | `3` | Intervalo de las vistas previas (s) |
| `--silence-duration` / `--silence-threshold` | `0.6` / `0.002` | Detección de pausas |
| `--max-segment-duration` / `--overlap-duration` | `15` / `1` | Cortes de frases largas |
| `--no-preview`, `--no-finalize`, `--record-audio` | | Ver arriba |
| `--queue-seconds` | `30` | Audio máximo en cola por fuente; si se excede, falla de forma explícita |

## Notas

- Las etiquetas de fuente («sistema», «micrófono») indican de dónde viene el audio; **no** distinguen hablantes.
- Pide permiso a los participantes antes de grabar o transcribir una reunión.
- Códigos de salida: 0 si la captura terminó bien, 1 si hubo un error de captura o de transcripción final.
