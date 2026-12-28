#!/usr/bin/env bash
set -euo pipefail

# Instala ou atualiza o KageKoe.app em /Applications, assinado com o certificado local.
# Uso: ./scripts/install-macos.sh [caminho/para/KageKoe.app]
# Ordem: assinar e verificar uma cópia temporária, encerrar o app em uso, trocar, verificar no
# lugar. Se algo falhar, a versão anterior volta. Não monta o bundle: assina o que estiver nele.

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_DIR="$(dirname "${SCRIPT_DIR}")"
# shellcheck source=scripts/lib/macos-codesign.sh
source "${SCRIPT_DIR}/lib/macos-codesign.sh"
# shellcheck source=scripts/lib/macos-install.sh
source "${SCRIPT_DIR}/lib/macos-install.sh"

TAURI_DIR="${REPO_DIR}/apps/desktop/src-tauri"
APP_SRC="${1:-${TAURI_DIR}/target/release/bundle/macos/KageKoe.app}"
APP_DST="/Applications/KageKoe.app"
ENTITLEMENTS_APP="${TAURI_DIR}/entitlements.plist"
ENTITLEMENTS_CLI="${TAURI_DIR}/entitlements-cli.plist"
CERT_NAME="${KAGE_KOE_CERT_NAME:-KageKoe Local Dev}"
LOGIN_KEYCHAIN="${HOME}/Library/Keychains/login.keychain-db"
BIN_DIR="/usr/local/bin"
STOP_TIMEOUT_SECONDS=10

die() {
  echo "[erro] $*" >&2
  exit 1
}

kk_as_admin() { sudo "$@"; }

[[ $# -le 1 ]] || die "Uso: $0 [caminho/para/KageKoe.app]"
[[ "$(uname -s)" == "Darwin" ]] || die "Este script só funciona no macOS."
[[ "${EUID}" -ne 0 ]] || die "Rode sem sudo: a assinatura usa o Keychain do seu usuário. O script pede a senha quando precisar."
[[ -d "${APP_SRC}" ]] || die "Bundle não encontrado em '${APP_SRC}'. Compile o app antes ou informe o caminho."
for file in "${ENTITLEMENTS_APP}" "${ENTITLEMENTS_CLI}"; do
  [[ -f "${file}" ]] || die "Entitlements ausentes: ${file}"
done
[[ "$(kk_plist_value "${APP_SRC}/Contents/Info.plist" CFBundleIdentifier)" == "${KK_APP_ID}" ]] \
  || die "'${APP_SRC}' não é o KageKoe (CFBundleIdentifier diferente de ${KK_APP_ID})."
MAIN_EXECUTABLE="$(kk_plist_value "${APP_SRC}/Contents/Info.plist" CFBundleExecutable)" \
  || die "O Info.plist do bundle não tem CFBundleExecutable."
[[ -f "${APP_SRC}/Contents/MacOS/${MAIN_EXECUTABLE}" ]] \
  || die "O executável principal '${MAIN_EXECUTABLE}' não está no bundle."

# Sobras de uma instalação interrompida à força (queda de energia, por exemplo).
for leftover in "${APP_DST}".backup.* "${APP_DST}".new.*; do
  kk_exists "${leftover}" || continue
  if ! kk_exists "${APP_DST}" && [[ "${leftover}" == "${APP_DST}".backup.* ]]; then
    echo "[erro] Uma instalação anterior foi interrompida. Restaure o app e rode de novo:" >&2
    echo "  sudo mv '${leftover}' '${APP_DST}'" >&2
    exit 1
  fi
  echo "[aviso] Sobra de uma instalação anterior, que você pode apagar: ${leftover}" >&2
done

all_identities="$(security find-identity -p codesigning "${LOGIN_KEYCHAIN}")" \
  || die "Não consegui ler o Keychain de login."
trusted_identities="$(security find-identity -v -p codesigning "${LOGIN_KEYCHAIN}")" \
  || die "Não consegui ler o Keychain de login."
ALL_HASHES="$(printf '%s\n%s\n' "${all_identities}" "${trusted_identities}" | kk_identity_hashes "${CERT_NAME}")"
IDENTITY="$(printf '%s\n' "${trusted_identities}" | kk_identity_hashes "${CERT_NAME}")"
[[ "$(kk_cert_decision "${ALL_HASHES}" "${IDENTITY}")" == "ready" ]] \
  || die "O certificado '${CERT_NAME}' não está pronto. Rode antes: ./scripts/setup-macos-codesign.sh"

RUN_ID="$(date +%Y%m%d%H%M%S)-$$"
APP_NEW="${APP_DST}.new.${RUN_ID}"
APP_BACKUP="${APP_DST}.backup.${RUN_ID}"
STAGE_DIR=""
HAD_PREVIOUS=0
SWAP_STARTED=0
COMMITTED=0

finish() {
  local status=$?
  trap - EXIT
  # Uma segunda interrupção não pode parar a restauração no meio.
  trap '' HUP INT TERM
  set +e
  if [[ "${SWAP_STARTED}" -eq 1 && "${COMMITTED}" -eq 0 ]]; then
    [[ "${status}" -ne 0 ]] || status=1
    echo "[info] Instalação não concluída; restaurando o estado anterior..." >&2
    if kk_rollback_app "${APP_NEW}" "${APP_DST}" "${APP_BACKUP}" "${HAD_PREVIOUS}"; then
      kk_sync_links "${BIN_DIR}" "${APP_DST}" >&2
      echo "[info] Estado anterior restaurado." >&2
    else
      echo "[erro] Não consegui restaurar. A versão anterior está em '${APP_BACKUP}' ou em '${APP_DST}'." >&2
    fi
  fi
  if kk_exists "${APP_NEW}"; then
    kk_remove_app_copy "${APP_NEW}" || echo "[aviso] Não apaguei '${APP_NEW}'." >&2
  fi
  # `rm -rf` fica reservado às cópias em /Applications; aqui o find só desce em STAGE_DIR.
  if [[ "${STAGE_DIR}" == */kagekoe-install.?????? && -d "${STAGE_DIR}" && ! -L "${STAGE_DIR}" && -O "${STAGE_DIR}" ]]; then
    find "${STAGE_DIR}" -delete || echo "[aviso] Não apaguei '${STAGE_DIR}'." >&2
  fi
  exit "${status}"
}
trap finish EXIT
trap 'exit 129' HUP
trap 'exit 130' INT
trap 'exit 143' TERM

# Assina o item $2 do bundle $1 com o perfil dele e confere o resultado.
sign_item() {
  local app="$1" item="$2" profile entitlement identifier
  local args
  profile="$(kk_signing_profile "${app}" "${item}")" || return 1
  entitlement="${profile%%$'\t'*}"
  identifier="${profile#*$'\t'}"
  args=(--force --options runtime --timestamp=none --keychain "${LOGIN_KEYCHAIN}" --sign "${IDENTITY}")
  case "${entitlement}" in
    app) args+=(--entitlements "${ENTITLEMENTS_APP}") ;;
    cli) args+=(--entitlements "${ENTITLEMENTS_CLI}") ;;
  esac
  if [[ "${identifier}" != "-" ]]; then
    args+=(--identifier "${identifier}")
  fi
  echo "      ${item#"$(dirname "${app}")/"}"
  codesign "${args[@]}" "${item}" || return 1
  codesign --verify --strict "${item}" || return 1
}

# Verificação estrita do bundle inteiro, mais o requisito que mantém as permissões do macOS.
verify_app() {
  local requirement
  codesign --verify --deep --strict --verbose=2 "$1" || return 1
  requirement="$(codesign -d -r- "$1" 2>/dev/null)" || return 1
  if ! kk_requirement_is_stable "${requirement}" "${KK_APP_ID}"; then
    echo "[erro] A assinatura não está presa ao certificado: ${requirement}" >&2
    return 1
  fi
}

echo "[1/5] Copiando o bundle para uma área temporária..."
STAGE_DIR="$(mktemp -d "${TMPDIR:-/tmp}/kagekoe-install.XXXXXX")"
STAGE_APP="${STAGE_DIR}/KageKoe.app"
# Sem atributos estendidos: a quarentena bloqueia o app, e os do Finder fazem o codesign falhar.
ditto --norsrc --noextattr --noqtn --noacl "${APP_SRC}" "${STAGE_APP}"
chmod -R u+w,a+rX,go-w "${STAGE_APP}"

echo "[2/5] Assinando de dentro para fora com '${CERT_NAME}'..."
SIGNING_ORDER="$(kk_signing_order "${STAGE_APP}")" || die "Não consegui listar o conteúdo do bundle."
while IFS= read -r item; do
  sign_item "${STAGE_APP}" "${item}" || die "Falha ao assinar ${item}. Nada mudou em /Applications."
done <<<"${SIGNING_ORDER}"
verify_app "${STAGE_APP}" || die "A cópia assinada não passou na verificação. Nada mudou em /Applications."

echo "[3/5] Copiando para /Applications (pede senha de administrador)..."
kk_as_admin ditto "${STAGE_APP}" "${APP_NEW}"
kk_as_admin chown -R root:wheel "${APP_NEW}"

echo "[4/5] Encerrando o KageKoe em uso (até ${STOP_TIMEOUT_SECONDS} s, para uma gravação fechar)..."
PROCESS_NAMES="$(printf '%s\n' KageKoe kage-core kage kage-worker-stt "${MAIN_EXECUTABLE}")"
stop_status=0
STILL_RUNNING="$(kk_stop_processes "$(id -u)" "${PROCESS_NAMES}" "${STOP_TIMEOUT_SECONDS}")" || stop_status=$?
if [[ "${stop_status}" -eq 1 ]]; then
  echo "[erro] Ainda em execução; nada foi trocado:" >&2
  printf '%s\n' "${STILL_RUNNING}" | sed 's/^/  /' >&2
  echo "Se for uma gravação, espere ela terminar de salvar e rode de novo. Não force o encerramento." >&2
  exit 1
elif [[ "${stop_status}" -ne 0 ]]; then
  die "Não consegui listar os processos; nada foi trocado."
fi

echo "[5/5] Trocando a versão instalada e verificando no lugar..."
if kk_exists "${APP_DST}"; then
  HAD_PREVIOUS=1
fi
SWAP_STARTED=1
kk_swap_app "${APP_NEW}" "${APP_DST}" "${APP_BACKUP}" || die "A troca em /Applications falhou."
verify_app "${APP_DST}" || die "O app instalado não passou na verificação."
kk_sync_links "${BIN_DIR}" "${APP_DST}" || die "Falha ao ajustar os links em ${BIN_DIR}."
COMMITTED=1

if [[ "${HAD_PREVIOUS}" -eq 1 ]]; then
  kk_remove_app_copy "${APP_BACKUP}" || echo "[aviso] Não apaguei o backup '${APP_BACKUP}'." >&2
fi
echo "[ok] KageKoe instalado e verificado em ${APP_DST}."
