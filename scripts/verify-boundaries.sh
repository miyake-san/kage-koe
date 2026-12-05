#!/usr/bin/env bash
# Prova da fronteira hexagonal (AGENTS.md §2 + RFC 07 §2.2). Somente leitura; seguro para rodar sempre.
#
# 1. Nenhuma crate em crates/core/* alcança (direta ou transitivamente) módulos externos, Tauri,
#    motores de documento/template ou servidores HTTP.
# 2. Somente `kage-core-storage` depende diretamente de `rusqlite` (escritor SQLite único).
# 3. (macOS) O binário `kage-core`, se compilado, não linka AppKit nem EventKit.
set -euo pipefail

cd "$(dirname "$0")/.."

FORBIDDEN_IN_CORE='^(kage-mod-[a-z-]+|tauri[a-z-]*|typst[a-z-]*|docx-rs|comrak|minijinja|axum|rmcp) '
failures=0

crate_name() {
    grep -m1 -E '^name[[:space:]]*=' "$1" | sed -E 's/^name[[:space:]]*=[[:space:]]*"([^"]+)".*/\1/'
}

echo "==> Anel Interno: dependências proibidas (transitivas)"
for manifest in crates/core/*/Cargo.toml; do
    name="$(crate_name "$manifest")"
    offenders="$(cargo tree -q -p "$name" -e normal,build --prefix none --format '{p}' | grep -E "$FORBIDDEN_IN_CORE" | sort -u || true)"
    if [[ -n "$offenders" ]]; then
        echo "  ✗ $name alcança dependências do Anel Externo:"
        echo "$offenders" | sed 's/^/      /'
        failures=$((failures + 1))
    else
        echo "  ✓ $name"
    fi
done

echo "==> SQLite: somente kage-core-storage pode depender diretamente de rusqlite"
for manifest in crates/core/*/Cargo.toml crates/modules/*/Cargo.toml; do
    name="$(crate_name "$manifest")"
    [[ "$name" == "kage-core-storage" ]] && continue
    if cargo tree -q -p "$name" -e normal --depth 1 --prefix none --format '{p}' | grep -qE '^rusqlite '; then
        echo "  ✗ $name depende diretamente de rusqlite (use o handle de kage-core-storage)"
        failures=$((failures + 1))
    fi
done
echo "  ✓ verificado"

echo "==> Ponte Swift: alvos do Core (FFI/Audio/Speech) não importam AppKit/EventKit/Cocoa"
core_swift_dirs=(native/macos-bridge/Sources/KageMacFFI native/macos-bridge/Sources/KageMacAudio native/macos-bridge/Sources/KageMacSpeech)
if grep -rnE '^\s*(@_exported\s+)?import\s+(AppKit|EventKit|Cocoa|SwiftUI)\b|#\s*(import|include)\s*<(AppKit|EventKit|Cocoa)/' "${core_swift_dirs[@]}"; then
    echo "  ✗ alvo Swift do Core importa framework de UI/calendário"
    failures=$((failures + 1))
else
    echo "  ✓ verificado"
fi

if [[ "$(uname -s)" == "Darwin" && -x target/debug/kage-core ]]; then
    echo "==> kage-core: frameworks de UI/calendário não podem estar linkados"
    if otool -L target/debug/kage-core | grep -E 'AppKit|EventKit'; then
        echo "  ✗ kage-core linka AppKit/EventKit"
        failures=$((failures + 1))
    else
        echo "  ✓ sem AppKit/EventKit"
    fi
fi

if ((failures > 0)); then
    echo "verify-boundaries: $failures violação(ões) encontrada(s)" >&2
    exit 1
fi
echo "verify-boundaries: OK"
