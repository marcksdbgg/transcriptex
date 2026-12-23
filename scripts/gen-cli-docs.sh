#!/usr/bin/env bash
# Regenera docs/cli.md desde la ayuda del binario.
set -euo pipefail
cd "$(dirname "$0")/.."
B="${1:-target/release/transcriptex}"
{
  echo "# Referencia de la CLI"; echo
  echo "Generada con \`transcriptex <comando> --help\` (transcriptex $($B --version | cut -d' ' -f2)). Para regenerarla: \`scripts/gen-cli-docs.sh\`."; echo
  echo '## transcriptex'; echo; echo '```text'; $B --help; echo '```'
  for c in video tiktok transcribe run scan audit search asr realtime cookies config doctor setup; do
    echo; echo "## transcriptex $c"; echo; echo '```text'; $B "$c" --help; echo '```'
  done
} > docs/cli.md
