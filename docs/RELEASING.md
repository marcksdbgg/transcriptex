# Cómo publicar una versión

1. Actualiza `version` en `Cargo.toml` y ejecuta `cargo update -p transcriptex` (para `Cargo.lock`).
2. Agrega la entrada en `CHANGELOG.md`.
3. Comprueba que todo esté en verde:

   ```bash
   cargo test
   cargo build --release --features cuda   # o vulkan
   scripts/gen-cli-docs.sh                 # si cambió alguna opción
   ```

4. Abre un PR hacia `main`. El CI (`.github/workflows/ci.yml`) prueba en Linux, Windows y macOS.
5. Opcional: lanza `Release` a mano sobre la rama del PR. Solo compila (la publicación exige un tag), y deja descargar los binarios para probarlos:

   ```bash
   gh workflow run release.yml --ref <rama>
   gh run download <run-id> -n transcriptex-x86_64-unknown-linux-gnu-cpu
   ```

   **Prueba siempre la transcripción en un equipo distinto del runner** (el problema de 1.0.0, «instrucción ilegal», solo aparecía fuera de GitHub).
6. Haz merge del PR y crea el tag sobre `main`:

   ```bash
   git tag v1.2.3 && git push origin v1.2.3
   ```

   El workflow `Release` compila las variantes y publica la release con `SHA256SUMS`, `install.sh` e `install.ps1`.

## Variantes

| Archivo | Plataforma | Notas |
|---|---|---|
| `…-x86_64-unknown-linux-gnu-cpu.tar.gz` | Linux x86_64 | AVX2 (Haswell+/Zen+), glibc 2.35+ |
| `…-x86_64-unknown-linux-gnu-vulkan.tar.gz` | Linux x86_64 | Cualquier GPU con driver Vulkan |
| `…-x86_64-unknown-linux-gnu-cuda.tar.gz` | Linux x86_64 | NVIDIA, runtime CUDA 12, arquitecturas sm_75–sm_90 |
| `…-aarch64-unknown-linux-gnu-cpu.tar.gz` | Linux ARM64 | NEON |
| `…-x86_64-pc-windows-msvc-cpu.zip` | Windows x64 | AVX2 |
| `…-aarch64-apple-darwin-metal.tar.gz` | macOS Apple Silicon | Metal |
| `…-x86_64-apple-darwin-metal.tar.gz` | macOS Intel | |

Pendiente: las variantes `cuda` y `vulkan` de Windows. Están en la matriz como opcionales y todavía fallan con el toolchain de Visual Studio 2026 de los runners: `cudafe++` se cae con CUDA 12.8, y el subproyecto de shaders Vulkan choca con la PDB (C1041; probablemente falte `/FS`).

## Reglas de compilación que no se deben romper

- `GGML_NATIVE=OFF` en los binarios publicados. El workflow lo fija junto con la base AVX2 en x86_64.
- `whisper-rs-sys` pasa a CMake cualquier variable de entorno `GGML_*`, `WHISPER_*` o `CMAKE_*`.
- Las variantes GPU de Windows compilan con Ninja dentro del entorno MSVC (`ilammy/msvc-dev-cmd`), y el `link` de Git se aparta para que no tape a `link.exe`.
