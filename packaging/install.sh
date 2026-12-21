#!/usr/bin/env sh
# Instalador de transcriptex para Linux y macOS.
#
#   curl -fsSL https://github.com/marcksdbgg/transcriptex/releases/latest/download/install.sh | sh
#
# Variables opcionales:
#   TRANSCRIPTEX_VARIANT=cpu|vulkan|cuda|metal   fuerza la variante (por defecto se detecta).
#   TRANSCRIPTEX_VERSION=v1.0.0                   versión concreta (por defecto la última).
#   TRANSCRIPTEX_INSTALL_DIR=~/.local/bin         carpeta de instalación.
#   TRANSCRIPTEX_NO_SETUP=1                       no descargar modelo/herramientas al final.
set -eu

REPO="marcksdbgg/transcriptex"
DIR="${TRANSCRIPTEX_INSTALL_DIR:-$HOME/.local/bin}"
VERSION="${TRANSCRIPTEX_VERSION:-latest}"

say() { printf '  %s\n' "$*"; }
fail() { printf 'error: %s\n' "$*" >&2; exit 1; }
need() { command -v "$1" >/dev/null 2>&1 || fail "falta '$1'"; }
need uname; need tar
if command -v curl >/dev/null 2>&1; then
  fetch() { curl -fsSL "$1" -o "$2"; }
elif command -v wget >/dev/null 2>&1; then
  fetch() { wget -qO "$2" "$1"; }
else
  fail "se necesita curl o wget"
fi

os=$(uname -s); arch=$(uname -m)
case "$os/$arch" in
  Linux/x86_64)            target=x86_64-unknown-linux-gnu ;;
  Linux/aarch64|Linux/arm64) target=aarch64-unknown-linux-gnu ;;
  Darwin/arm64)            target=aarch64-apple-darwin ;;
  Darwin/x86_64)           target=x86_64-apple-darwin ;;
  *) fail "plataforma no soportada: $os/$arch (compila con: cargo install --git https://github.com/$REPO)" ;;
esac

detect_variant() {
  if [ "$os" = Darwin ]; then echo metal; return; fi
  if [ "$target" != x86_64-unknown-linux-gnu ]; then echo cpu; return; fi
  if command -v nvidia-smi >/dev/null 2>&1 && nvidia-smi >/dev/null 2>&1 \
     && { ldconfig -p 2>/dev/null | grep -q 'libcublas.so.12'; }; then
    echo cuda; return
  fi
  if ldconfig -p 2>/dev/null | grep -q 'libvulkan.so.1' || [ -e /usr/lib/libvulkan.so.1 ] \
     || [ -e /usr/lib/x86_64-linux-gnu/libvulkan.so.1 ]; then
    if command -v nvidia-smi >/dev/null 2>&1 || ls /dev/dri/renderD* >/dev/null 2>&1; then
      echo vulkan; return
    fi
  fi
  echo cpu
}
variant="${TRANSCRIPTEX_VARIANT:-$(detect_variant)}"

if [ "$VERSION" = latest ]; then
  base="https://github.com/$REPO/releases/latest/download"
else
  base="https://github.com/$REPO/releases/download/$VERSION"
fi

tmp=$(mktemp -d); trap 'rm -rf "$tmp"' EXIT

install_variant() {
  name="transcriptex-$target-$1"
  say "Descargando $name ..."
  fetch "$base/$name.tar.gz" "$tmp/$name.tar.gz" || return 1
  if fetch "$base/SHA256SUMS" "$tmp/SHA256SUMS" 2>/dev/null; then
    expected=$(grep " $name.tar.gz\$" "$tmp/SHA256SUMS" | cut -d' ' -f1)
    if command -v sha256sum >/dev/null 2>&1; then actual=$(sha256sum "$tmp/$name.tar.gz" | cut -d' ' -f1)
    else actual=$(shasum -a 256 "$tmp/$name.tar.gz" | cut -d' ' -f1); fi
    [ -z "$expected" ] || [ "$expected" = "$actual" ] || fail "checksum inválido para $name"
  fi
  tar -xzf "$tmp/$name.tar.gz" -C "$tmp"
  mkdir -p "$DIR"
  install -m 755 "$tmp/$name/transcriptex" "$DIR/transcriptex.new"
  if "$DIR/transcriptex.new" --version >/dev/null 2>&1; then
    mv "$DIR/transcriptex.new" "$DIR/transcriptex"
    return 0
  fi
  rm -f "$DIR/transcriptex.new"
  return 1
}

if ! install_variant "$variant"; then
  [ "$variant" = cpu ] || [ "$variant" = metal ] && fail "no se pudo instalar la variante $variant"
  say "La variante $variant no arranca en esta máquina; se instala la variante cpu."
  install_variant cpu || fail "no se pudo instalar transcriptex"
  variant=cpu
fi

say "Instalado: $("$DIR/transcriptex" --version) ($variant) en $DIR/transcriptex"
case ":$PATH:" in
  *":$DIR:"*) ;;
  *) say "Agrega $DIR a tu PATH (por ejemplo en ~/.bashrc o ~/.zshrc): export PATH=\"$DIR:\$PATH\"" ;;
esac
if [ "$os" = Linux ] && ! command -v parec >/dev/null 2>&1; then
  say "Para 'realtime' en Linux instala las utilidades de PulseAudio/PipeWire (parec, pactl)."
fi
if [ "${TRANSCRIPTEX_NO_SETUP:-0}" != 1 ]; then
  say "Preparando herramientas y modelo (transcriptex setup)..."
  "$DIR/transcriptex" setup || say "setup incompleto: puedes repetirlo con 'transcriptex setup'"
fi
