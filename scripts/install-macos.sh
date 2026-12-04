#!/usr/bin/env bash
set -euo pipefail

# Instala (ou atualiza) KageKoe.app em /Applications com assinatura local persistente.
# Uso: ./scripts/install-macos.sh /caminho/para/KageKoe.app

APP_SRC="${1:-apps/desktop/src-tauri/target/release/bundle/macos/KageKoe.app}"
APP_DST="/Applications/KageKoe.app"
CERT_NAME="${KAGE_KOE_CERT_NAME:-KageKoe Local Dev}"

if [[ ! -d "${APP_SRC}" ]]; then
  echo "[erro] Bundle não encontrado em: ${APP_SRC}" >&2
  echo "Compile o app antes ou informe o caminho do .app como argumento." >&2
  exit 1
fi

echo "[1/3] Copiando ${APP_SRC} para ${APP_DST} (requer admin)..."
sudo rm -rf "${APP_DST}"
sudo cp -R "${APP_SRC}" "${APP_DST}"
sudo xattr -rd com.apple.quarantine "${APP_DST}" 2>/dev/null || true

echo "[2/3] Assinando bundle com '${CERT_NAME}' para preservar permissões TCC..."
codesign --force --deep --options runtime --sign "${CERT_NAME}" "${APP_DST}"

echo "[3/3] Validando assinatura..."
codesign -dv --verbose=4 "${APP_DST}" 2>&1 | grep -E "Authority|Identifier" || true
echo "[ok] KageKoe instalado em ${APP_DST}."
