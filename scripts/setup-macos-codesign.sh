#!/usr/bin/env bash
set -euo pipefail

# Cria, uma única vez, um certificado local de Code Signing no Keychain do macOS, para manter as
# permissões (microfone, áudio do sistema, fala, calendário) entre recompilações, sem conta paga da
# Apple. Pode ser repetido: com o certificado pronto, não muda nada.
# Pede a senha do Keychain e a de administrador na tela; não as recebe por argumento nem variável.

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck source=scripts/lib/macos-codesign.sh
source "${SCRIPT_DIR}/lib/macos-codesign.sh"

CERT_NAME="${KAGE_KOE_CERT_NAME:-KageKoe Local Dev}"
LOGIN_KEYCHAIN="${HOME}/Library/Keychains/login.keychain-db"
SYSTEM_KEYCHAIN="/Library/Keychains/System.keychain"
PARTITIONS="apple-tool:,apple:,codesign:"

die() {
  echo "[erro] $*" >&2
  exit 1
}

[[ "$(uname -s)" == "Darwin" ]] || die "Este script só funciona no macOS."
[[ "${EUID}" -ne 0 ]] || die "Rode sem sudo: o certificado fica no Keychain do seu usuário."
kk_valid_cert_name "${CERT_NAME}" || die "Nome de certificado inválido: use letras, números, espaço, ponto, _ ou -."
for tool in openssl security awk; do
  command -v "${tool}" >/dev/null 2>&1 || die "Ferramenta ausente no PATH: ${tool}"
done

umask 077
TMP_DIR=""

# Apaga pelo nome só o que este script cria.
cleanup() {
  local status=$?
  trap - EXIT
  if [[ -n "${TMP_DIR}" ]]; then
    rm -f "${TMP_DIR}/openssl.cnf" "${TMP_DIR}/dev.key" "${TMP_DIR}/dev.crt" "${TMP_DIR}/dev.p12" \
      || status=1
    rmdir "${TMP_DIR}" || status=1
  fi
  exit "${status}"
}
trap cleanup EXIT
trap 'exit 129' HUP
trap 'exit 130' INT
trap 'exit 143' TERM

ALL_HASHES=""
TRUSTED_HASHES=""

read_identities() {
  local all trusted
  # Sem `-v`, o security também lista identidades sem confiança.
  all="$(security find-identity -p codesigning "${LOGIN_KEYCHAIN}")" \
    || die "Não consegui listar as identidades de ${LOGIN_KEYCHAIN}."
  trusted="$(security find-identity -v -p codesigning "${LOGIN_KEYCHAIN}")" \
    || die "Não consegui listar as identidades confiáveis de ${LOGIN_KEYCHAIN}."
  ALL_HASHES="$(printf '%s\n%s\n' "${all}" "${trusted}" | kk_identity_hashes "${CERT_NAME}")"
  TRUSTED_HASHES="$(printf '%s\n' "${trusted}" | kk_identity_hashes "${CERT_NAME}")"
}

print_partition_command() {
  echo "  security set-key-partition-list -S '${PARTITIONS}' -s -l '${CERT_NAME}' '${LOGIN_KEYCHAIN}'" >&2
}

create_identity() {
  local pass
  echo "[1/3] Gerando a chave e o certificado '${CERT_NAME}' (10 anos)..."
  # Senha descartável: protege o PKCS#12 só entre o openssl e o security, dentro de TMP_DIR.
  pass="$(openssl rand -hex 24)" || die "O openssl não gerou a senha temporária."
  KK_P12_PASS="${pass}" kk_generate_p12 openssl "${CERT_NAME}" "${TMP_DIR}" \
    || die "O openssl não gerou o certificado."

  echo "[2/3] Importando no Keychain de login..."
  # O `security import` só aceita a senha por argumento; ela é aleatória e deixa de valer aqui.
  security import "${TMP_DIR}/dev.p12" -k "${LOGIN_KEYCHAIN}" -P "${pass}" -T /usr/bin/codesign \
    || die "O Keychain recusou a importação."

  echo "      Liberando a chave para o codesign (digite a senha do seu Keychain de login)..."
  # `-l` limita a mudança à nossa chave; sem ele, mudaria todas as chaves de assinatura do Keychain.
  if ! security set-key-partition-list -S "${PARTITIONS}" -s -l "${CERT_NAME}" \
    "${LOGIN_KEYCHAIN}" >/dev/null; then
    echo "[erro] O certificado foi importado, mas a chave não foi liberada para o codesign." >&2
    echo "Repita só esta etapa e depois rode este script de novo:" >&2
    print_partition_command
    exit 1
  fi
}

# Exporta para TMP_DIR/dev.crt o certificado público da identidade $1.
export_certificate() {
  local hash="$1" certs fingerprint
  certs="$(security find-certificate -a -c "${CERT_NAME}" -Z -p "${LOGIN_KEYCHAIN}")" \
    || die "Não consegui ler o certificado do Keychain."
  printf '%s\n' "${certs}" | kk_extract_pem "${hash}" >"${TMP_DIR}/dev.crt"
  fingerprint="$(openssl x509 -noout -fingerprint -sha1 -in "${TMP_DIR}/dev.crt")" \
    || die "Não encontrei no Keychain o certificado ${hash}."
  [[ "$(kk_normalize_fingerprint "${fingerprint}")" == "${hash}" ]] \
    || die "O certificado exportado não é o da identidade ${hash}."
}

apply_trust() {
  echo "[3/3] Aplicando a confiança para assinatura de código (pede senha de administrador)..."
  sudo security add-trusted-cert -d -r trustRoot -p codeSign -k "${SYSTEM_KEYCHAIN}" "${TMP_DIR}/dev.crt" \
    || die "A confiança não foi aplicada. Rode este script de novo: ele repete só esta etapa."
}

read_identities
DECISION="$(kk_cert_decision "${ALL_HASHES}" "${TRUSTED_HASHES}")"

case "${DECISION}" in
  ready)
    echo "[ok] O certificado '${CERT_NAME}' já está pronto (${TRUSTED_HASHES}). Nada a fazer."
    exit 0
    ;;
  duplicate)
    echo "[erro] Há mais de uma identidade '${CERT_NAME}' no Keychain de login:" >&2
    while IFS= read -r hash; do
      case "${TRUSTED_HASHES}" in
        *"${hash}"*) echo "  ${hash} (confiável)" >&2 ;;
        *) echo "  ${hash} (sem confiança)" >&2 ;;
      esac
    done <<<"${ALL_HASHES}"
    echo "Fique com uma só, de preferência a confiável, que já assinou o app. Para apagar outra," >&2
    echo "troque SHA1 pelo código dela e rode este script de novo:" >&2
    echo "  security delete-identity -Z SHA1 '${LOGIN_KEYCHAIN}'" >&2
    exit 1
    ;;
esac

TMP_DIR="$(mktemp -d "${TMPDIR:-/tmp}/kagekoe-codesign.XXXXXX")"

if [[ "${DECISION}" == "create" ]]; then
  create_identity
else
  echo "[info] O certificado '${CERT_NAME}' já existe, mas sem confiança; não vou gerar outro."
  echo "[info] Se a execução anterior parou ao liberar a chave para o codesign, rode também:"
  print_partition_command
  export_certificate "${ALL_HASHES}"
fi
apply_trust

read_identities
if [[ "$(kk_cert_decision "${ALL_HASHES}" "${TRUSTED_HASHES}")" != "ready" ]]; then
  die "O certificado ainda não aparece como válido. No Acesso às Chaves, confira a validade e se 'Assinatura de Código' está em 'Confiar Sempre'."
fi
echo "[ok] Certificado '${CERT_NAME}' pronto (${TRUSTED_HASHES})."
