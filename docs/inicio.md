# Inicio rápido

## 1. Instalar

```bash
# Linux / macOS
curl -fsSL https://github.com/marcksdbgg/transcriptex/releases/latest/download/install.sh | sh
```

```powershell
# Windows (PowerShell)
irm https://github.com/marcksdbgg/transcriptex/releases/latest/download/install.ps1 | iex
```

- **Qué hace:** el instalador detecta tu GPU y elige la variante (`cuda`, `vulkan`, `metal` o `cpu`). Verifica el SHA-256, comprueba que el binario arranque y ejecuta `transcriptex setup`.
- **Dónde queda:** en `~/.local/bin` (Linux/macOS) o en `%LOCALAPPDATA%\Programs\transcriptex` (Windows, agregado al PATH).

## 2. Comprobar

```bash
transcriptex --version
transcriptex doctor          # GPU compilada, herramientas (yt-dlp, ffmpeg) y modelos
```

## 3. Configurar (opcional)

```bash
transcriptex config set language es
transcriptex config set video_output ~/transcriptex/videos
transcriptex config set tiktok_output ~/transcriptex/tiktok
```

Todas las claves están en [configuracion.md](configuracion.md).

## 4. Usar

```bash
transcriptex "https://www.youtube.com/watch?v=ID"          # video de YouTube → carpeta completa
transcriptex "https://www.tiktok.com/@cuenta/video/123"    # TikTok → carpeta completa
transcriptex "https://www.youtube.com/@canal"              # canal → subtítulos de todos los videos
transcriptex reunion.mp4                                   # archivo → transcripción
transcriptex realtime --language es --output reunion.txt   # en vivo
```

Qué comando se elige con cada link: [enlaces.md](enlaces.md).

## Requisitos

- **Ninguno para empezar:** yt-dlp, ffmpeg (si no hay uno en el sistema), Deno (si no hay Node/Deno/Bun) y los modelos se descargan solos la primera vez.
- **Espacio:** unos 1,7 GB para el modelo Whisper `large-v3-turbo` (en CPU se usa el cuantizado de ~550 MB) más ~50 MB de herramientas.
- **`realtime` en Linux:** `parec` y `pactl` (PulseAudio o `pipewire-pulse`).

## Variables del instalador

| Variable | Efecto |
|---|---|
| `TRANSCRIPTEX_VARIANT=cpu\|vulkan\|cuda\|metal` | Fuerza la variante |
| `TRANSCRIPTEX_VERSION=v1.1.0` | Instala una versión concreta (por defecto la última) |
| `TRANSCRIPTEX_INSTALL_DIR=/ruta` | Carpeta de instalación |
| `TRANSCRIPTEX_NO_SETUP=1` | No descargar el modelo ni las herramientas al final |

Para actualizar, vuelve a ejecutar el instalador.

## Compilar desde el código

Requisitos: Rust 1.85+, CMake y un compilador C++ (whisper.cpp se compila dentro).

```bash
cargo install --git https://github.com/marcksdbgg/transcriptex                    # CPU (Metal en macOS)
cargo install --git https://github.com/marcksdbgg/transcriptex --features cuda    # NVIDIA (CUDA toolkit)
cargo install --git https://github.com/marcksdbgg/transcriptex --features vulkan  # cualquier GPU (Vulkan SDK)
```

Es la forma de tener GPU en Windows mientras no haya binarios GPU publicados para Windows, o de usar una versión de CUDA distinta de la 12.
