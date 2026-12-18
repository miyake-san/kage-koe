#!/usr/bin/env bash
# Baixa o modelo Silero VAD v5 e a ONNX Runtime (macOS arm64) para um workspace do kage-koe.
# Idempotente: arquivos já presentes não são baixados de novo. Nada disso vai para o git.
#
# Uso:  ./scripts/fetch-vad-assets.sh [WORKSPACE]
#       WORKSPACE padrão: $KAGE_KOE_DATA_DIR ou ~/kage-teste
#
# Layout (igual ao modo portátil do app, RFC 07 §3.5):
#   <WORKSPACE>/_system/models/silero-vad/silero_vad.onnx
#   <WORKSPACE>/_system/runtimes/onnxruntime/libonnxruntime.dylib
#
# Integridade: as fontes são oficiais (snakers4/silero-vad e microsoft/onnxruntime). O SHA-256 de
# cada arquivo é gravado em `<arquivo>.sha256` no primeiro download e conferido nas execuções
# seguintes (trust-on-first-use); para fixar um valor conhecido, exporte SILERO_SHA256/ORT_SHA256.
set -euo pipefail

WORKSPACE="${1:-${KAGE_KOE_DATA_DIR:-$HOME/kage-teste}}"
ORT_VERSION="${ORT_VERSION:-1.20.1}"
SILERO_URL="https://github.com/snakers4/silero-vad/raw/master/src/silero_vad/data/silero_vad.onnx"
ORT_URL="https://github.com/microsoft/onnxruntime/releases/download/v${ORT_VERSION}/onnxruntime-osx-arm64-${ORT_VERSION}.tgz"

MODEL_DIR="$WORKSPACE/_system/models/silero-vad"
RUNTIME_DIR="$WORKSPACE/_system/runtimes/onnxruntime"
MODEL="$MODEL_DIR/silero_vad.onnx"
DYLIB="$RUNTIME_DIR/libonnxruntime.dylib"

if [[ "$(uname -s)" != "Darwin" || "$(uname -m)" != "arm64" ]]; then
    echo "Este script baixa a runtime para macOS arm64; ajuste ORT_URL para outra plataforma." >&2
    exit 1
fi

sha256_of() { shasum -a 256 "$1" | awk '{print $1}'; }

# O pacote traz também os símbolos de depuração (`*.dylib.dSYM/.../libonnxruntime.X.dylib`, um
# "dSYM companion file" com o mesmo nome): só a biblioteca de verdade serve para o dlopen.
is_real_dylib() { file -b "$1" | grep -q "dynamically linked shared library"; }

# verify FILE [EXPECTED]: confere contra EXPECTED, ou contra FILE.sha256, ou grava FILE.sha256.
verify() {
    local file="$1" expected="${2:-}" actual
    actual="$(sha256_of "$file")"
    if [[ -n "$expected" ]]; then
        [[ "$actual" == "$expected" ]] || { echo "✗ SHA-256 divergente em $file: $actual ≠ $expected" >&2; exit 1; }
    elif [[ -f "$file.sha256" ]]; then
        [[ "$actual" == "$(cat "$file.sha256")" ]] || { echo "✗ $file mudou desde o primeiro download (SHA-256 diferente)" >&2; exit 1; }
    else
        echo "$actual" > "$file.sha256"
    fi
    echo "  sha256 $actual"
}

mkdir -p "$MODEL_DIR" "$RUNTIME_DIR"

if [[ -f "$MODEL" ]]; then
    echo "• Modelo já presente: $MODEL"
else
    echo "• Baixando Silero VAD v5…"
    curl -fsSL --retry 3 -o "$MODEL.download" "$SILERO_URL"
    mv "$MODEL.download" "$MODEL"
fi
verify "$MODEL" "${SILERO_SHA256:-}"

if [[ -f "$DYLIB" ]] && ! is_real_dylib "$DYLIB"; then
    # Versões antigas deste script copiavam o arquivo de símbolos (dSYM); o SHA-256 gravado era o dele.
    echo "• $DYLIB não é uma biblioteca (provavelmente o dSYM); baixando de novo…"
    rm -f "$DYLIB" "$DYLIB.sha256"
fi

if [[ -f "$DYLIB" ]]; then
    echo "• ONNX Runtime já presente: $DYLIB"
else
    echo "• Baixando ONNX Runtime ${ORT_VERSION} (osx-arm64)…"
    TMP="$(mktemp -d)"
    trap 'rm -rf "$TMP"' EXIT
    curl -fsSL --retry 3 -o "$TMP/ort.tgz" "$ORT_URL"
    verify "$TMP/ort.tgz" "${ORT_SHA256:-}"
    tar -xzf "$TMP/ort.tgz" -C "$TMP"
    SRC="$(find "$TMP" -name "libonnxruntime.${ORT_VERSION}.dylib" -type f -not -path "*.dSYM/*" | head -n 1)"
    [[ -n "$SRC" ]] || { echo "✗ dylib não encontrada no pacote" >&2; exit 1; }
    is_real_dylib "$SRC" || { echo "✗ $SRC não é uma biblioteca dinâmica: $(file -b "$SRC")" >&2; exit 1; }
    cp "$SRC" "$DYLIB.download"
    mv "$DYLIB.download" "$DYLIB"
fi
verify "$DYLIB" ""

echo
echo "Pronto. Para usar nos testes e probes:"
echo "  export KAGE_SILERO_MODEL=\"$MODEL\""
echo "  export ORT_DYLIB_PATH=\"$DYLIB\""
