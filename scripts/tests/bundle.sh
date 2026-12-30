#!/bin/bash
set -euo pipefail

# Prova o bundle montado sem o Keychain e sem abrir o app: assina uma cópia temporária com a
# identidade ad hoc (`-`), pela mesma função do instalador, e roda o kage-core e o worker dela.
# Uso: just test-bundle (depois de just build-macos)
# A cópia é do usuário, não do root: o kage-core tem de recusar a ONNX Runtime dela. Que o macOS a
# aceita com o entitlement, e só com ele, é provado por um programa de teste. As duas coisas juntas,
# com o Silero em uso, só no app instalado: kage-core doctor.
# O kage-core roda só `doctor`, com HOME e workspace temporários: não pede permissão.

SCRIPTS_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
REPO_DIR="$(dirname "${SCRIPTS_DIR}")"
# shellcheck source=scripts/lib/macos-codesign.sh
source "${SCRIPTS_DIR}/lib/macos-codesign.sh"
# shellcheck source=scripts/lib/macos-install.sh
source "${SCRIPTS_DIR}/lib/macos-install.sh"
# shellcheck source=scripts/lib/macos-bundle.sh
source "${SCRIPTS_DIR}/lib/macos-bundle.sh"

TAURI_DIR="${REPO_DIR}/apps/desktop/src-tauri"
APP="${1:-${TAURI_DIR}/target/release/bundle/macos/KageKoe.app}"
ENTITLEMENT="com.apple.security.cs.disable-library-validation"
[[ -d "${APP}" ]] || { echo "[erro] Falta o bundle '${APP}'. Monte-o com: just build-macos" >&2; exit 1; }

# `pwd -P`: o doctor mostra o caminho sem links, e a pasta temporária do macOS é um.
WORK="$(cd "$(mktemp -d "${TMPDIR:-/tmp}/kagekoe-prova.XXXXXX")" && pwd -P)"
finish() {
  local status=$?
  trap - EXIT
  if [[ "${WORK}" == */kagekoe-prova.?????? && -d "${WORK}" ]]; then find "${WORK}" -delete; fi
  exit "${status}"
}
kk_trap_exit finish

FAILED=0
check() {
  if [[ "$2" == "$3" ]]; then
    echo "ok: $1"
  else
    echo "FALHOU: $1"
    printf '  esperado: %s\n  obtido:   %s\n' "$2" "$3"
    FAILED=$((FAILED + 1))
  fi
}

# Roda `doctor` com $1, num ambiente limpo mais as variáveis de $2 em diante.
doctor() {
  local exe="$1"
  shift
  env -i HOME="${WORK}/home" KAGE_KOE_DATA_DIR="${WORK}/dados" "$@" "${exe}" doctor "${DOCTOR_ARGS[@]+"${DOCTOR_ARGS[@]}"}"
}
json_field() { plutil -extract "$2" raw -o - "$1"; }

mkdir "${WORK}/home" "${WORK}/dados"

echo "== O bundle montado"
check "conferência do bundle" ok "$(kk_check_bundle "${APP}" "${REPO_DIR}/apps/desktop/ui/dist" 2>&1 && echo ok)"

echo "== Assinatura"
GOOD="${WORK}/KageKoe.app"
ditto --norsrc --noextattr --noqtn --noacl "${APP}" "${GOOD}"
kk_sign_bundle "${GOOD}" "${TAURI_DIR}/entitlements.plist" "${TAURI_DIR}/entitlements-cli.plist" --sign -
check "codesign --verify --deep --strict" ok "$(codesign --verify --deep --strict "${GOOD}" 2>&1 && echo ok)"
while IFS= read -r item; do
  case "${item}" in
    MacOS/KageKoe | MacOS/kage-core) expected=1 label=com ;;
    *) expected=0 label=sem ;;
  esac
  signature="$(codesign -d --entitlements - --xml "${GOOD}/Contents/${item}" 2>/dev/null)"
  check "${item}: ${label} ${ENTITLEMENT}" "${expected}" "$(printf '%s' "${signature}" | grep -c "${ENTITLEMENT}" || true)"
  flags="$(codesign -dv "${GOOD}/Contents/${item}" 2>&1 | grep -o 'flags=.*runtime' || true)"
  check "${item}: Hardened Runtime" sim "${flags:+sim}"
done <<<"${KK_BUNDLE_CODE}"

echo "== A cópia do instalador"
# Sem root: o chown fica de fora.
kk_as_admin() { [[ "$1" == chown ]] || "$@"; }
INSTALLED="${WORK}/instalado.app"
check "copia" ok "$(kk_install_copy "${GOOD}" "${INSTALLED}" 2>&1 && echo ok)"
check "a assinatura continua válida" ok "$(codesign --verify --deep --strict "${INSTALLED}" 2>&1 && echo ok)"
check "mesmo conteúdo" ok "$(diff -r "${GOOD}" "${INSTALLED}" && echo ok)"
check "os executáveis continuam executáveis" "" "$(find "${INSTALLED}/Contents/MacOS" "${INSTALLED}/Contents/Helpers" -type f ! -perm -111)"

echo "== A cópia do usuário não carrega a ONNX Runtime, nem a dela nem outra"
DOCTOR_ARGS=()
doctor "${GOOD}/Contents/MacOS/kage-core"
OWN="${GOOD}/Contents/Frameworks/libonnxruntime.dylib"
DOCTOR_ARGS=(--json)
ln -s "${GOOD}/Contents/MacOS/kage-core" "${WORK}/kage-core"
# Uma biblioteca que funciona, nos três lugares de onde ela viria fora do bundle.
mkdir -p "${WORK}/dados/_system/runtimes/onnxruntime" "${WORK}/dados/_system/config"
cp "${OWN}" "${WORK}/plantada.dylib"
cp "${OWN}" "${WORK}/dados/_system/runtimes/onnxruntime/libonnxruntime.dylib"
printf '[vad]\nonnxruntime_dylib = "%s"\n' "${WORK}/plantada.dylib" >"${WORK}/dados/_system/config/config.toml"
for exe in "${GOOD}/Contents/MacOS/kage-core" "${WORK}/kage-core"; do
  doctor "${exe}" ORT_DYLIB_PATH="${WORK}/plantada.dylib" >"${WORK}/doctor.json"
  check "${exe#"${WORK}/"}: VAD de energia" energy "$(json_field "${WORK}/doctor.json" vad.engine)"
  check "${exe#"${WORK}/"}: só considera a do bundle" "false ${OWN}" \
    "$(json_field "${WORK}/doctor.json" vad.onnxruntime.loaded) $(json_field "${WORK}/doctor.json" vad.onnxruntime.path)"
  check "${exe#"${WORK}/"}: diz que ela é do usuário" 1 \
    "$(json_field "${WORK}/doctor.json" vad.onnxruntime.error | grep -c "pertence ao usuário $(id -u)" || true)"
  check "${exe#"${WORK}/"}: avisa o que ignorou" 1 "$(json_field "${WORK}/doctor.json" vad.config_warnings)"
done

echo "== Fora do bundle, o mesmo executável não aceita outra biblioteca"
mkdir "${WORK}/solto"
cp "${GOOD}/Contents/MacOS/kage-core" "${WORK}/solto/kage-core"
# Com o modelo, só falta a biblioteca: um kage-core sem a trava usaria o Silero aqui.
doctor "${WORK}/solto/kage-core" ORT_DYLIB_PATH="${WORK}/plantada.dylib" \
  KAGE_SILERO_MODEL="${GOOD}/Contents/Resources/silero_vad.onnx" >"${WORK}/doctor.json"
check "o modelo está à mão" "${GOOD}/Contents/Resources/silero_vad.onnx" "$(json_field "${WORK}/doctor.json" vad.silero_model.value)"
check "nenhuma ONNX Runtime" null "$(plutil -extract vad.onnxruntime json -o - "${WORK}/doctor.json" 2>/dev/null || grep -o '"onnxruntime": *null' "${WORK}/doctor.json" | grep -o null)"
check "VAD de energia" energy "$(json_field "${WORK}/doctor.json" vad.engine)"

echo "== O que o entitlement muda"
sed "/${ENTITLEMENT}/,/<true\/>/d" "${TAURI_DIR}/entitlements-cli.plist" >"${WORK}/sem.plist"
plutil -lint -s "${WORK}/sem.plist"
xcrun clang -Wall -Werror -o "${WORK}/com" "${SCRIPTS_DIR}/tests/dlopen.c"
cp "${WORK}/com" "${WORK}/sem"
codesign --force --options runtime --entitlements "${TAURI_DIR}/entitlements-cli.plist" --sign - "${WORK}/com"
codesign --force --options runtime --entitlements "${WORK}/sem.plist" --sign - "${WORK}/sem"
check "com ele, a ONNX Runtime do bundle abre" carregou "$("${WORK}/com" "${OWN}" || true)"
check "sem ele, o macOS a recusa pela assinatura" 1 "$({ "${WORK}/sem" "${OWN}" || true; } | grep -c 'different Team IDs' || true)"

echo "== Worker"
# Quadros do protocolo: tamanho (u32 LE), tipo e payload. Init (1), Ping (7) e Shutdown (6).
init="{\"model_path\":\"${WORK}/plantada.dylib\",\"language\":null}"
{
  # shellcheck disable=SC2059 # o formato é o próprio byte do tamanho
  printf "\\x$(printf '%02x' "$((${#init} % 256))")\\x$(printf '%02x' "$((${#init} / 256))")\\x00\\x00\\x01"
  printf '%s' "${init}"
  printf '\x00\x00\x00\x00\x07\x00\x00\x00\x00\x06'
} | env -i "${GOOD}/Contents/Helpers/kage-worker-stt" --engine fake >"${WORK}/resposta"
check "responde Ready e Pong" '1100000002{"engine":"fake"}0000000008' \
  "$(od -An -v -tx1 -N5 "${WORK}/resposta" | tr -d ' \n')$(tail -c +6 "${WORK}/resposta" | head -c 17)$(tail -c 5 "${WORK}/resposta" | od -An -v -tx1 | tr -d ' \n')"

[[ "${FAILED}" -eq 0 ]] || { echo "${FAILED} verificações falharam."; exit 1; }
echo "Tudo certo."
