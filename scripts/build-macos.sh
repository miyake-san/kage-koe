#!/usr/bin/env bash
set -euo pipefail

# Monta o KageKoe.app em apps/desktop/src-tauri/target/release/bundle/macos.
# Uso: ./scripts/build-macos.sh [WORKSPACE]
#   WORKSPACE: onde o fetch-vad-assets.sh deixou o modelo Silero e a ONNX Runtime.
#   Padrão: $KAGE_KOE_DATA_DIR ou ~/kage-teste, como no fetch-vad-assets.sh.
# Não baixa modelos nem bibliotecas nativas (o npm e o cargo usam os lockfiles), não assina e não
# instala: isso é do install-macos.sh. O bundle anterior só sai do lugar depois que o novo passa na
# conferência.

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_DIR="$(dirname "${SCRIPT_DIR}")"
# shellcheck source=scripts/lib/macos-codesign.sh
source "${SCRIPT_DIR}/lib/macos-codesign.sh"
# shellcheck source=scripts/lib/macos-bundle.sh
source "${SCRIPT_DIR}/lib/macos-bundle.sh"

TAURI_DIR="${REPO_DIR}/apps/desktop/src-tauri"
TAURI_CONF="${TAURI_DIR}/tauri.conf.json"
UI_DIR="${REPO_DIR}/apps/desktop/ui"
OUT_DIR="${TAURI_DIR}/target/release/bundle/macos"
APP="${OUT_DIR}/KageKoe.app"

die() {
  echo "[erro] $*" >&2
  exit 1
}

need() {
  command -v "$1" >/dev/null 2>&1 || die "Falta '$1'. $2"
}

STAGE_DIR=""
finish() {
  local status=$?
  trap '' HUP INT TERM PIPE
  trap - EXIT
  # Sem `rm -rf` em caminho variável: o find só desce na pasta que este script criou.
  if [[ "${STAGE_DIR}" == "${OUT_DIR}"/.montagem.?????? && -d "${STAGE_DIR}" && ! -L "${STAGE_DIR}" ]]; then
    if [[ -e "${STAGE_DIR}/anterior.app" && ! -e "${APP}" ]]; then
      mv "${STAGE_DIR}/anterior.app" "${APP}" || true
    fi
    find "${STAGE_DIR}" -delete || echo "[aviso] Não apaguei '${STAGE_DIR}'." >&2
  fi
  exit "${status}"
}

[[ $# -le 1 ]] || die "Uso: $0 [WORKSPACE]"
[[ "$(uname -s)" == "Darwin" && "$(uname -m)" == "arm64" ]] || die "O bundle só é montado num Mac com Apple Silicon."
WORKSPACE="${1:-${KAGE_KOE_DATA_DIR:-${HOME}/kage-teste}}"

echo "[1/5] Conferindo as ferramentas, a ONNX Runtime e o modelo Silero..."
need cargo "Instale o Rust: https://rustup.rs"
need swift "Instale as ferramentas da Apple: xcode-select --install"
need node "Instale o Node: brew install node"
need npm "Instale o Node: brew install node"
need cmake "O Whisper precisa dele para compilar: brew install cmake"
for tool in otool lipo plutil sips iconutil; do
  need "${tool}" "Instale as ferramentas da Apple: xcode-select --install"
done
ORT_DYLIB="$(kk_asset_path "${WORKSPACE}" ort)"
SILERO_MODEL="$(kk_asset_path "${WORKSPACE}" silero)"
FETCH_HINT="Baixe com: ./scripts/fetch-vad-assets.sh '${WORKSPACE}' (ou passe outra pasta para este script). Se o arquivo existe e é outro, apague antes ele e o <arquivo>.sha256 ao lado; se o recém-baixado também não servir, a versão publicada mudou, e o SHA-256 em scripts/lib/macos-bundle.sh precisa ser revisto."
kk_check_asset "${ORT_DYLIB}" ort || die "${FETCH_HINT}"
kk_check_asset "${SILERO_MODEL}" silero || die "${FETCH_HINT}"

MACOSX_DEPLOYMENT_TARGET="$(kk_plist_value "${TAURI_CONF}" bundle.macOS.minimumSystemVersion)" \
  || die "O tauri.conf.json não tem bundle.macOS.minimumSystemVersion."
export MACOSX_DEPLOYMENT_TARGET
# Esta variável trocaria o tauri.conf.json na compilação.
unset TAURI_CONFIG

echo "[2/5] Compilando a interface..."
npm ci --prefix "${UI_DIR}"
npm run build --prefix "${UI_DIR}"

# Um pacote por vez: juntos, o Cargo uniria as features, e o `kage` ganharia a captura de áudio.
build_workspace_bin() {
  cargo build --release --locked --manifest-path "${REPO_DIR}/Cargo.toml" \
    --target-dir "${REPO_DIR}/target" "$@"
}
echo "[3/5] Compilando o kage-core, o kage e o worker do Whisper..."
build_workspace_bin -p kage-core-cli --bin kage-core --features macos-live,bundle,model-download
build_workspace_bin -p kage-cli --bin kage
build_workspace_bin -p kage-worker-stt --bin kage-worker-stt --features whisper-metal

echo "[4/5] Compilando o app..."
cargo build --release --locked --manifest-path "${TAURI_DIR}/Cargo.toml" \
  --target-dir "${TAURI_DIR}/target" --features bundle

echo "[5/5] Montando e conferindo o bundle..."
mkdir -p "${OUT_DIR}"
kk_trap_exit finish
STAGE_DIR="$(mktemp -d "${OUT_DIR}/.montagem.XXXXXX")"
NEW_APP="${STAGE_DIR}/KageKoe.app"
CONTENTS="${NEW_APP}/Contents"
mkdir -p "${CONTENTS}/MacOS" "${CONTENTS}/Helpers" "${CONTENTS}/Frameworks" "${CONTENTS}/Resources"
install -m 755 "${TAURI_DIR}/target/release/kage-koe-desktop" "${CONTENTS}/MacOS/KageKoe"
install -m 755 "${REPO_DIR}/target/release/kage-core" "${REPO_DIR}/target/release/kage" "${CONTENTS}/MacOS/"
install -m 755 "${REPO_DIR}/target/release/kage-worker-stt" "${CONTENTS}/Helpers/"
install -m 755 "${ORT_DYLIB}" "${CONTENTS}/Frameworks/libonnxruntime.dylib"
install -m 644 "${SILERO_MODEL}" "${CONTENTS}/Resources/silero_vad.onnx"
# De novo, agora na cópia: o workspace pode ter mudado durante a compilação.
kk_check_asset "${CONTENTS}/Frameworks/libonnxruntime.dylib" ort || die "A ONNX Runtime mudou durante o build."
kk_check_asset "${CONTENTS}/Resources/silero_vad.onnx" silero || die "O modelo Silero mudou durante o build."
kk_write_info_plist "${TAURI_DIR}/Info.plist" "${TAURI_CONF}" "${CONTENTS}/Info.plist" \
  || die "Não consegui montar o Info.plist."
kk_make_icns "${TAURI_DIR}/icons/icon.png" "${CONTENTS}/Resources/icon.icns" "${STAGE_DIR}" \
  || die "Não consegui gerar o ícone."
kk_check_bundle "${NEW_APP}" "${UI_DIR}/dist" || die "O bundle não passou na conferência; o anterior, se havia, não foi trocado."
kk_replace_bundle "${NEW_APP}" "${APP}" "${STAGE_DIR}" || die "Não consegui trocar o bundle em ${OUT_DIR}."

echo "[ok] ${APP} ($(du -sh "${APP}" | cut -f1 | tr -d ' '))"
echo "Ainda sem a assinatura local. Para assinar e instalar: just install-macos"
