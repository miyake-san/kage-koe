#!/usr/bin/env bash
set -euo pipefail

# Cria um certificado local self-signed de Code Signing no Keychain do macOS
# para manter permissões TCC (Microfone, Core Audio Process Tap, EventKit, Accessibility)
# persistentes entre recompilações locais sem conta Apple Developer paga.

CERT_NAME="${KAGE_KOE_CERT_NAME:-KageKoe Local Dev}"
KEYCHAIN="${HOME}/Library/Keychains/login.keychain-db"

if security find-identity -v -p codesigning "${KEYCHAIN}" | grep -q "\"${CERT_NAME}\""; then
  echo "[ok] Certificado '${CERT_NAME}' já existe em ${KEYCHAIN}."
  exit 0
fi

TMP_DIR="$(mktemp -d)"
trap 'rm -rf "${TMP_DIR}"' EXIT

PASS="kage-koe-local-import"

echo "[1/3] Gerando par de chaves e certificado self-signed '${CERT_NAME}' (10 anos)..."
openssl req -x509 -newkey rsa:2048 -days 3650 \
  -keyout "${TMP_DIR}/dev.key" \
  -out "${TMP_DIR}/dev.crt" \
  -nodes \
  -subj "/CN=${CERT_NAME}" \
  -addext "keyUsage=critical,digitalSignature" \
  -addext "extendedKeyUsage=codeSigning"

echo "[2/3] Empacotando em PKCS#12 e importando no Keychain..."
openssl pkcs12 -export -legacy \
  -in "${TMP_DIR}/dev.crt" \
  -inkey "${TMP_DIR}/dev.key" \
  -out "${TMP_DIR}/dev.p12" \
  -password "pass:${PASS}"

security import "${TMP_DIR}/dev.p12" \
  -k "${KEYCHAIN}" \
  -P "${PASS}" \
  -T /usr/bin/codesign

echo "[3/3] Aplicando confiança de Code Signing (pode solicitar senha de admin/Touch ID)..."
sudo security add-trusted-cert -d -r trustRoot -p codeSign -k /Library/Keychains/System.keychain "${TMP_DIR}/dev.crt" || {
  echo "[aviso] Confiança automática não aplicada; abra o Acesso às Chaves (Keychain Access), procure '${CERT_NAME}' e defina 'Assinatura de Código' como 'Confiar Sempre'."
}

echo "[ok] Certificado pronto. Verifique com: security find-identity -v -p codesigning"
