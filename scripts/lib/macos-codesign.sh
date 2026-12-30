# shellcheck shell=bash
# Funções de assinatura usadas por setup-macos-codesign.sh, build-macos.sh e install-macos.sh.
# Só decidem e leem texto ou arquivos, sem `security` nem `sudo`. Só kk_sign_bundle chama `codesign`,
# com a identidade que receber.
# Compatível com o bash 3.2 do macOS. Testes: scripts/tests/run.sh.

KK_APP_ID="dev.miyake.kagekoe"

# Roda a função $1 na saída, inclusive por sinal. PIPE entra na lista porque, com a saída num
# `| tee`, o Ctrl+C mata o leitor e o próximo echo encerraria o script sem limpeza.
kk_trap_exit() {
  # shellcheck disable=SC2064
  trap "$1" EXIT
  trap 'exit 129' HUP
  trap 'exit 130' INT
  trap 'exit 141' PIPE
  trap 'exit 143' TERM
}

# Saída do setup-macos-codesign.sh: apaga pelo nome só o que ele cria em TMP_DIR.
kk_finish_codesign() {
  local status=$?
  # Antes de tudo: um segundo Ctrl+C não pode deixar a chave privada em disco.
  trap '' HUP INT TERM PIPE
  trap - EXIT
  set +e
  if [[ -n "${TMP_DIR}" ]]; then
    rm -f "${TMP_DIR}/openssl.cnf" "${TMP_DIR}/dev.key" "${TMP_DIR}/dev.crt" "${TMP_DIR}/dev.p12" \
      || status=1
    rmdir "${TMP_DIR}" || status=1
  fi
  exit "${status}"
}

# O nome vai para o openssl.cnf e para buscas no Keychain: só caracteres sem significado especial.
# Espaço no fim é recusado: o OpenSSL o corta, e o nome nunca seria achado de novo no Keychain.
kk_valid_cert_name() {
  local re='^[A-Za-z0-9]([A-Za-z0-9 ._-]*[A-Za-z0-9._-])?$'
  [[ "$1" =~ $re ]]
}

# Lê a saída de `security find-identity` e imprime o SHA-1 de cada identidade com o nome exato,
# uma vez só (sem `-v`, a mesma identidade aparece em duas seções).
kk_identity_hashes() {
  KK_NAME="$1" awk '
    $1 ~ /^[0-9]+\)$/ && length($2) == 40 && $2 ~ /^[0-9A-Fa-f]+$/ {
      quoted = "\"" ENVIRON["KK_NAME"] "\""
      start = index($0, "\"")
      if (start == 0 || substr($0, start, length(quoted)) != quoted) next
      rest = substr($0, start + length(quoted))
      if (rest != "" && rest !~ /^ *\(/) next
      hash = toupper($2)
      if (!(hash in seen)) { seen[hash] = 1; print hash }
    }'
}

# Conta as linhas não vazias do texto.
kk_count_lines() {
  printf '%s\n' "$1" | awk 'NF { n++ } END { print n + 0 }'
}

# Decide o que fazer com o certificado. $1: identidades com ou sem confiança; $2: só as confiáveis.
# Imprime: create | trust | ready | duplicate.
kk_cert_decision() {
  local total trusted
  total="$(kk_count_lines "$1")"
  trusted="$(kk_count_lines "$2")"
  if [[ "${total}" -ge 2 || "${trusted}" -ge 2 ]]; then
    echo duplicate
  elif [[ "${trusted}" -eq 1 ]]; then
    echo ready
  elif [[ "${total}" -eq 1 ]]; then
    echo trust
  else
    echo create
  fi
}

# Lê `security find-certificate -a -Z -p` e imprime o PEM do certificado com o SHA-1 pedido.
kk_extract_pem() {
  KK_HASH="$1" awk '
    /^SHA-1 hash:/ { current = toupper($3) }
    /^-----BEGIN CERTIFICATE-----/ && !done && current == toupper(ENVIRON["KK_HASH"]) { printing = 1 }
    printing { print }
    /^-----END CERTIFICATE-----/ && printing { printing = 0; done = 1 }'
}

# Converte a saída de `openssl x509 -fingerprint -sha1` no formato do `security` (sem dois-pontos).
kk_normalize_fingerprint() {
  local value="${1##*=}"
  printf '%s\n' "${value//:/}" | tr '[:lower:]' '[:upper:]'
}

kk_openssl_config() {
  cat <<EOF
[req]
distinguished_name = req_dn
x509_extensions = codesign_ext
prompt = no

[req_dn]
CN = $1
O = KageKoe Personal Local Dev

[codesign_ext]
basicConstraints = critical, CA:false
keyUsage = critical, digitalSignature
extendedKeyUsage = critical, codeSigning
subjectKeyIdentifier = hash
EOF
}

# Gera chave, certificado e PKCS#12 em $3 (diretório). $1: openssl; $2: nome.
# A senha do PKCS#12 vem da variável exportada KK_P12_PASS, fora da linha de comando.
# 3DES e SHA-1 são pedidos pelo nome: é o formato que o `security import` lê, e funciona no OpenSSL
# do Homebrew e no LibreSSL do sistema, sem a opção `-legacy` (que o LibreSSL não tem).
kk_generate_p12() {
  local openssl_bin="$1" name="$2" dir="$3"
  kk_openssl_config "${name}" >"${dir}/openssl.cnf" || return 1
  "${openssl_bin}" req -x509 -newkey rsa:3072 -sha256 -days 3650 -nodes \
    -config "${dir}/openssl.cnf" \
    -keyout "${dir}/dev.key" -out "${dir}/dev.crt" || return 1
  "${openssl_bin}" pkcs12 -export \
    -keypbe PBE-SHA1-3DES -certpbe PBE-SHA1-3DES -macalg sha1 \
    -in "${dir}/dev.crt" -inkey "${dir}/dev.key" -out "${dir}/dev.p12" \
    -name "${name}" -passout env:KK_P12_PASS || return 1
}

# Um requisito com `cdhash` muda a cada compilação e perde as permissões do macOS.
# $1: saída de `codesign -d -r-`; $2: identificador esperado.
kk_requirement_is_stable() {
  case "$1" in
    *cdhash*) return 1 ;;
  esac
  case "$1" in
    *"identifier \"$2\" and certificate "* | *"identifier $2 and certificate "*) return 0 ;;
  esac
  return 1
}

# Os testes trocam esta função para não depender de binários reais.
kk_describe_file() {
  /usr/bin/file -b "$1"
}

kk_plist_value() {
  plutil -extract "$2" raw -o - "$1" 2>/dev/null
}

# Verdadeiro se $1 é o executável principal de um bundle (assinado junto com o bundle).
kk_is_bundle_main_executable() {
  local file="$1" macos_dir contents main
  macos_dir="$(dirname "${file}")"
  contents="$(dirname "${macos_dir}")"
  [[ "$(basename "${macos_dir}")" == "MacOS" && "$(basename "${contents}")" == "Contents" ]] || return 1
  [[ -f "${contents}/Info.plist" ]] || return 1
  main="$(kk_plist_value "${contents}/Info.plist" CFBundleExecutable)" || return 1
  [[ "$(basename "${file}")" == "${main}" ]]
}

# Ordena caminhos do mais profundo para o mais raso.
kk_sort_deepest_first() {
  awk '{ path = $0; depth = gsub("/", "/"); print depth "\t" path }' \
    | LC_ALL=C sort -t "$(printf '\t')" -k1,1nr -k2,2 | cut -f2-
}

# Imprime "<entitlement><TAB><identificador>" para um item do bundle. $1: bundle; $2: item.
# Entitlement: app | cli | none. Identificador "-": o codesign deriva do Info.plist ou do nome.
kk_signing_profile() {
  local app="$1" item="$2"
  if [[ "${item}" == "${app}" ]]; then
    printf 'app\t%s\n' "${KK_APP_ID}"
    return 0
  fi
  case "${item}" in
    "${app}/Contents/MacOS/kage-core") printf 'cli\t%s.core\n' "${KK_APP_ID}" ;;
    "${app}/Contents/MacOS/kage") printf 'none\t%s.cli\n' "${KK_APP_ID}" ;;
    */kage-worker-stt) printf 'none\t%s.worker-stt\n' "${KK_APP_ID}" ;;
    *) printf 'none\t-\n' ;;
  esac
}

# Lista o que assinar em $1, um caminho por linha, de dentro para fora; o bundle vem por último.
kk_signing_order() {
  local app="$1" file description files
  files="$(find "${app}" -type f -print)" || return 1
  {
    while IFS= read -r file; do
      [[ -n "${file}" ]] || continue
      description="$(kk_describe_file "${file}")" || return 1
      case "${description}" in
        *Mach-O*) ;;
        *) continue ;;
      esac
      kk_is_bundle_main_executable "${file}" || printf '%s\n' "${file}"
    done <<<"${files}"
    find "${app}" -type d \( -name '*.framework' -o -name '*.app' -o -name '*.xpc' \
      -o -name '*.appex' -o -name '*.bundle' -o -name '*.plugin' \) -print || return 1
  } | kk_sort_deepest_first
}

# Assina o bundle $1 de dentro para fora e confere cada item. $2 e $3: entitlements do app e do
# kage-core. O resto vai para o codesign: a identidade e, se for o caso, o Keychain.
kk_sign_bundle() {
  local app="$1" entitlements_app="$2" entitlements_cli="$3" order item profile args
  shift 3
  order="$(kk_signing_order "${app}")" || return 1
  while IFS= read -r item; do
    profile="$(kk_signing_profile "${app}" "${item}")" || return 1
    args=(--force --options runtime --timestamp=none "$@")
    case "${profile%%$'\t'*}" in
      app) args+=(--entitlements "${entitlements_app}") ;;
      cli) args+=(--entitlements "${entitlements_cli}") ;;
    esac
    if [[ "${profile#*$'\t'}" != "-" ]]; then
      args+=(--identifier "${profile#*$'\t'}")
    fi
    echo "      ${item#"$(dirname "${app}")/"}"
    codesign "${args[@]}" "${item}" || return 1
    codesign --verify --strict "${item}" || return 1
  done <<<"${order}"
}
