#!/bin/bash
# As funções trocadas pelos testes são chamadas por scripts/lib, fora da vista do shellcheck.
# shellcheck disable=SC2329
set -euo pipefail

# Testa scripts/lib e confere os scripts de montagem, assinatura e instalação sem executá-los.
# Não usa Keychain, codesign, sudo nem /Applications. Uso: just test-scripts
# Os arquivos de teste ficam em target/script-tests (fora do git; `cargo clean` apaga).

SCRIPTS_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
REPO_DIR="$(dirname "${SCRIPTS_DIR}")"
# shellcheck source=scripts/lib/macos-codesign.sh
source "${SCRIPTS_DIR}/lib/macos-codesign.sh"
# shellcheck source=scripts/lib/macos-install.sh
source "${SCRIPTS_DIR}/lib/macos-install.sh"
# shellcheck source=scripts/lib/macos-bundle.sh
source "${SCRIPTS_DIR}/lib/macos-bundle.sh"

mkdir -p "${REPO_DIR}/target/script-tests"
WORK="$(mktemp -d "${REPO_DIR}/target/script-tests/run.XXXXXX")"
PASSED=0
FAILED=0

pass() { PASSED=$((PASSED + 1)); }
fail() {
  FAILED=$((FAILED + 1))
  echo "FALHOU: $1" >&2
}
assert_eq() {
  if [[ "$2" == "$3" ]]; then
    pass
  else
    fail "$1"
    printf '  esperado: %q\n  obtido:   %q\n' "$2" "$3" >&2
  fi
}
assert_ok() {
  local name="$1"
  shift
  if "$@"; then pass; else fail "${name}"; fi
}
assert_fails() {
  local name="$1"
  shift
  if "$@" 2>/dev/null; then fail "${name}"; else pass; fi
}

H1="AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA1"
H2="BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB2"
NAME="KageKoe Local Dev"

# --- Critério 1: certificado -------------------------------------------------------------------

test_identities() {
  local untrusted trusted others
  untrusted="Policy: Code Signing
  Matching identities
  1) ${H1} \"${NAME}\" (CSSMERR_TP_NOT_TRUSTED)
     1 identities found

  Valid identities only
     0 valid identities found"
  trusted="Policy: Code Signing
  Matching identities
  1) ${H1} \"${NAME}\"
     1 identities found

  Valid identities only
  1) ${H1} \"${NAME}\"
     1 valid identities found"
  others="  1) ${H1} \"${NAME} 2\"
  2) ${H2} \"Outro ${NAME}\"
     2 valid identities found"
  assert_eq "identidade sem confiança é contada" "${H1}" "$(printf '%s\n' "${untrusted}" | kk_identity_hashes "${NAME}")"
  assert_eq "a mesma identidade em duas seções conta uma vez" "${H1}" "$(printf '%s\n' "${trusted}" | kk_identity_hashes "${NAME}")"
  assert_eq "nomes parecidos não contam" "" "$(printf '%s\n' "${others}" | kk_identity_hashes "${NAME}")"
  assert_eq "duas identidades com o mesmo nome" "${H1}
${H2}" "$(printf '  1) %s "%s"\n  2) %s "%s" (CSSMERR_TP_NOT_TRUSTED)\n' "${H1}" "${NAME}" "${H2}" "${NAME}" | kk_identity_hashes "${NAME}")"
}

test_cert_decision() {
  assert_eq "nenhuma identidade: cria" create "$(kk_cert_decision "" "")"
  assert_eq "uma sem confiança: só confia" trust "$(kk_cert_decision "${H1}" "")"
  assert_eq "uma confiável: pronta" ready "$(kk_cert_decision "${H1}" "${H1}")"
  assert_eq "uma confiável e outra não: duplicada" duplicate "$(kk_cert_decision "${H1}
${H2}" "${H1}")"
  assert_eq "duas sem confiança: duplicada" duplicate "$(kk_cert_decision "${H1}
${H2}" "")"
}

test_cert_name() {
  assert_ok "nome padrão" kk_valid_cert_name "${NAME}"
  assert_fails "nome vazio" kk_valid_cert_name ""
  assert_fails "nome com quebra de linha" kk_valid_cert_name "Kage
[x]"
  assert_fails "nome com cifrão" kk_valid_cert_name "Kage\$HOME"
  assert_fails "nome que parece opção" kk_valid_cert_name "-k"
  assert_fails "nome terminando em espaço" kk_valid_cert_name "${NAME} "
  assert_ok "nome de uma letra" kk_valid_cert_name "K"
}

test_extract_pem() {
  local dump
  dump="SHA-256 hash: 00
SHA-1 hash: ${H1}
-----BEGIN CERTIFICATE-----
um
-----END CERTIFICATE-----
SHA-256 hash: 11
SHA-1 hash: ${H2}
-----BEGIN CERTIFICATE-----
dois
-----END CERTIFICATE-----"
  assert_eq "escolhe o PEM pelo SHA-1" "-----BEGIN CERTIFICATE-----
dois
-----END CERTIFICATE-----" "$(printf '%s\n' "${dump}" | kk_extract_pem "${H2}")"
  assert_eq "SHA-1 ausente não devolve PEM" "" "$(printf '%s\n' "${dump}" | kk_extract_pem "CC")"
  assert_eq "impressão digital do OpenSSL" "AB01CD" "$(kk_normalize_fingerprint "sha1 Fingerprint=ab:01:CD")"
}

# --- Critério 2: PKCS#12 com os dois OpenSSL ---------------------------------------------------

test_generate_p12() {
  local bin dir text index=0
  for bin in /usr/bin/openssl /opt/homebrew/bin/openssl /usr/local/bin/openssl; do
    [[ -x "${bin}" ]] || continue
    index=$((index + 1))
    dir="${WORK}/p12-${index}"
    mkdir "${dir}"
    if (umask 077 && KK_P12_PASS=teste kk_generate_p12 "${bin}" "${NAME}" "${dir}") 2>"${dir}/log"; then
      pass
    else
      fail "gera PKCS#12 com ${bin}: $(tail -n 3 "${dir}/log")"
      continue
    fi
    text="$("${bin}" x509 -noout -text -in "${dir}/dev.crt")"
    case "${text}" in
      *"CA:FALSE"*"Digital Signature"*"Code Signing"*) pass ;;
      *) fail "extensões do certificado com ${bin}" ;;
    esac
    text="$(KK_P12_PASS=teste "${bin}" pkcs12 -info -noout -in "${dir}/dev.p12" -passin env:KK_P12_PASS 2>&1)" || true
    case "${text}" in
      *PBES2*) fail "formato moderno, que o Keychain recusa, com ${bin}" ;;
      *pbeWithSHA1And3-KeyTripleDES-CBC*) pass ;;
      *) fail "formato do PKCS#12 com ${bin}: ${text}" ;;
    esac
    assert_eq "chave só para o dono com ${bin}" "-rw-------" "$(find "${dir}/dev.key" -exec ls -l {} + | cut -c1-10)"
    rm -f "${dir}/dev.key" "${dir}/dev.p12"
  done
  assert_ok "havia um openssl para testar" test "${index}" -ge 1
}

# --- Critérios 3 e 6: assinatura ---------------------------------------------------------------

test_signing_order() {
  local app="${WORK}/sign/KageKoe.app" expected
  local fw="${app}/Contents/Frameworks/Foo.framework"
  mkdir -p "${app}/Contents/MacOS" "${app}/Contents/Helpers" "${app}/Contents/Resources" "${fw}/Versions/A/Libraries"
  cat >"${app}/Contents/Info.plist" <<'EOF'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict><key>CFBundleExecutable</key><string>kage-koe-desktop</string></dict></plist>
EOF
  local file
  for file in "${app}/Contents/MacOS/kage-koe-desktop" "${app}/Contents/MacOS/kage-core" \
    "${app}/Contents/MacOS/kage" "${app}/Contents/Helpers/kage-worker-stt" \
    "${app}/Contents/Frameworks/lib com espaco.dylib" "${fw}/Versions/A/Foo" \
    "${fw}/Versions/A/Libraries/libbar.dylib"; do
    echo "Mach-O de teste" >"${file}"
  done
  echo "texto" >"${app}/Contents/Resources/leia.txt"
  ln -s A "${fw}/Versions/Current"

  expected="${fw}/Versions/A/Libraries/libbar.dylib
${fw}/Versions/A/Foo
${app}/Contents/Frameworks/Foo.framework
${app}/Contents/Frameworks/lib com espaco.dylib
${app}/Contents/Helpers/kage-worker-stt
${app}/Contents/MacOS/kage
${app}/Contents/MacOS/kage-core
${app}"
  # O conteúdo do arquivo faz o papel da descrição do `file`.
  kk_describe_file() { cat "$1"; }
  assert_eq "ordem de dentro para fora, sem o executável principal" "${expected}" "$(kk_signing_order "${app}")"

  local minimal="${WORK}/sign-min/KageKoe.app"
  mkdir -p "${minimal}/Contents/MacOS"
  cp "${app}/Contents/Info.plist" "${minimal}/Contents/Info.plist"
  echo "Mach-O" >"${minimal}/Contents/MacOS/kage-koe-desktop"
  assert_eq "bundle sem CLIs, worker e ONNX Runtime" "${minimal}" "$(kk_signing_order "${minimal}")"
}

test_signing_profile() {
  local app="/x/KageKoe.app" tab
  tab="$(printf '\t')"
  assert_eq "perfil do app" "app${tab}dev.miyake.kagekoe" "$(kk_signing_profile "${app}" "${app}")"
  assert_eq "perfil do kage-core" "cli${tab}dev.miyake.kagekoe.core" "$(kk_signing_profile "${app}" "${app}/Contents/MacOS/kage-core")"
  assert_eq "o kage não carrega a ONNX Runtime nem usa o microfone" "none${tab}dev.miyake.kagekoe.cli" "$(kk_signing_profile "${app}" "${app}/Contents/MacOS/kage")"
  assert_eq "worker sem acesso ao microfone" "none${tab}dev.miyake.kagekoe.worker-stt" "$(kk_signing_profile "${app}" "${app}/Contents/Helpers/kage-worker-stt")"
  assert_eq "dylib sem entitlements" "none${tab}-" "$(kk_signing_profile "${app}" "${app}/Contents/Frameworks/libonnxruntime.dylib")"
}

# Um entitlement a mais, sobretudo de cs.*, afrouxa o Hardened Runtime.
test_entitlements() {
  local file expected="com.apple.security.cs.disable-library-validation
com.apple.security.device.audio-input
com.apple.security.network.client"
  for file in entitlements.plist entitlements-cli.plist; do
    assert_eq "chaves de ${file}" "${expected}" \
      "$(sed -n 's/.*<key>\(.*\)<\/key>.*/\1/p' "${REPO_DIR}/apps/desktop/src-tauri/${file}" | LC_ALL=C sort)"
  done
}

test_requirement() {
  assert_ok "requisito preso ao certificado" kk_requirement_is_stable \
    'designated => identifier "dev.miyake.kagekoe" and certificate leaf = H"ab"' "${KK_APP_ID}"
  assert_fails "assinatura ad-hoc" kk_requirement_is_stable 'designated => cdhash H"ab"' "${KK_APP_ID}"
  assert_fails "outro identificador" kk_requirement_is_stable \
    'designated => identifier "dev.miyake.kagekoe.core" and certificate leaf = H"ab"' "${KK_APP_ID}"
  assert_fails "requisito vazio" kk_requirement_is_stable "" "${KK_APP_ID}"
}

# --- Critério 4: caminhos e troca --------------------------------------------------------------

test_removable_path() {
  local path
  assert_ok "backup" kk_is_removable_path "/Applications/KageKoe.app.backup.20261228203100-42"
  assert_ok "cópia nova" kk_is_removable_path "/Applications/KageKoe.app.new.20261228203100-42"
  for path in "" "/" "/Applications" "/Applications/" "/Applications/KageKoe.app" "/Applications/KageKoe.app.backup." \
    "/Applications/KageKoe.app.backup.1-2/.." "/Applications/KageKoe.app.backup.1-2/../Safari.app" \
    "/Applications/KageKoe.app.new.1-2 /" "/tmp/Applications/KageKoe.app.new.1-2" "KageKoe.app.new.1-2" \
    "/Applications/KageKoe.app.new.1-2
/"; do
    assert_fails "caminho recusado: '${path}'" kk_is_removable_path "${path}"
  done
  assert_fails "sem argumento" kk_is_removable_path
}

# A remoção de verdade é trocada por um registro: o teste confere que nada chega ao rm.
test_remove_guard() {
  local calls="${WORK}/rm-calls"
  : >"${calls}"
  kk_as_admin() { echo "$*" >>"${calls}"; }
  assert_fails "não apaga caminho vazio" kk_remove_app_copy ""
  assert_fails "não apaga o app instalado" kk_remove_app_copy "/Applications/KageKoe.app"
  assert_eq "nenhum rm foi chamado" "" "$(cat "${calls}")"
}

make_app() {
  mkdir -p "$1"
  echo "$2" >"$1/versao"
}

test_install_copy() {
  local d="${WORK}/copia"
  local calls="${d}/chamadas"
  # Sem root, o chown não roda: só fica registrado.
  kk_as_admin() {
    echo "$1" >>"${calls}"
    [[ "$1" == chown ]] || "$@"
  }
  make_app "${d}/origem/Contents/MacOS" 1
  echo x >"${d}/origem/Contents/MacOS/exe"
  chmod 775 "${d}/origem/Contents/MacOS/exe"
  ln -s MacOS/exe "${d}/origem/Contents/link"
  assert_ok "copia" kk_install_copy "${d}/origem" "${d}/destino"
  assert_eq "ordem" "cp chown chmod chmod" "$(paste -sd' ' "${calls}")"
  assert_ok "mesmo conteúdo" diff -r "${d}/origem" "${d}/destino"
  assert_ok "continua executável" test -x "${d}/destino/Contents/MacOS/exe"
  assert_ok "o link continua link" test -L "${d}/destino/Contents/link"
  assert_eq "ninguém mais escreve" "" "$(find "${d}/destino" ! -type l \( -perm -020 -o -perm -002 \))"
  assert_fails "não copia por cima" kk_install_copy "${d}/origem" "${d}/destino"
  kk_as_admin() { [[ "$1" != chown ]]; }
  assert_fails "sem o chown, falha" kk_install_copy "${d}/origem" "${d}/outro"
}

test_swap_and_rollback() {
  local d
  kk_as_admin() { "$@"; }

  d="${WORK}/swap-update"
  make_app "${d}/new" 2
  make_app "${d}/dst" 1
  assert_ok "atualiza" kk_swap_app "${d}/new" "${d}/dst" "${d}/backup"
  assert_eq "novo no lugar" 2 "$(cat "${d}/dst/versao")"
  assert_eq "anterior no backup" 1 "$(cat "${d}/backup/versao")"
  assert_ok "verificação falhou: desfaz" kk_rollback_app "${d}/new" "${d}/dst" "${d}/backup" 1
  assert_eq "anterior de volta" 1 "$(cat "${d}/dst/versao")"
  assert_eq "novo no caminho temporário" 2 "$(cat "${d}/new/versao")"
  assert_fails "backup não sobra" kk_exists "${d}/backup"
  assert_ok "desfazer de novo não muda nada" kk_rollback_app "${d}/new" "${d}/dst" "${d}/backup" 1
  assert_eq "anterior continua" 1 "$(cat "${d}/dst/versao")"

  d="${WORK}/swap-first"
  make_app "${d}/new" 2
  assert_ok "primeira instalação" kk_swap_app "${d}/new" "${d}/dst" "${d}/backup"
  assert_ok "desfaz a primeira instalação" kk_rollback_app "${d}/new" "${d}/dst" "${d}/backup" 0
  assert_fails "nada fica instalado" kk_exists "${d}/dst"

  d="${WORK}/swap-second-mv"
  make_app "${d}/new" 2
  make_app "${d}/dst" 1
  kk_as_admin() { [[ "$2" != */new ]] && "$@"; }
  assert_fails "segundo mv falha" kk_swap_app "${d}/new" "${d}/dst" "${d}/backup"
  kk_as_admin() { "$@"; }
  assert_ok "desfaz troca pela metade" kk_rollback_app "${d}/new" "${d}/dst" "${d}/backup" 1
  assert_eq "anterior de volta após troca pela metade" 1 "$(cat "${d}/dst/versao")"

  d="${WORK}/swap-first-mv"
  make_app "${d}/new" 2
  make_app "${d}/dst" 1
  kk_as_admin() { return 1; }
  assert_fails "primeiro mv falha" kk_swap_app "${d}/new" "${d}/dst" "${d}/backup"
  assert_ok "nada a desfazer" kk_rollback_app "${d}/new" "${d}/dst" "${d}/backup" 1
  assert_eq "anterior intacto" 1 "$(cat "${d}/dst/versao")"

  kk_as_admin() { "$@"; }
  d="${WORK}/swap-link"
  make_app "${d}/new" 2
  make_app "${d}/outro" 1
  ln -s "${d}/outro" "${d}/dst"
  assert_fails "destino que é link é recusado" kk_swap_app "${d}/new" "${d}/dst" "${d}/backup"
  assert_ok "o link continua" test -L "${d}/dst"
}

test_leftovers() {
  local d="${WORK}/leftovers" out status=0
  local old="${d}/KageKoe.app.backup.20261227000000-9" new="${d}/KageKoe.app.backup.20261228000000-1"
  assert_eq "sem sobras, sem aviso" "" "$(kk_check_leftovers "${d}/KageKoe.app" 2>&1)"
  make_app "${old}" 1
  make_app "${new}" 2
  out="$(kk_check_leftovers "${d}/KageKoe.app" 2>&1)" || status=$?
  assert_eq "app sumido com backup: para" 1 "${status}"
  assert_eq "sugere o backup mais recente" "  sudo mv '${new}' '${d}/KageKoe.app'" "$(printf '%s\n' "${out}" | grep 'sudo mv')"
  make_app "${d}/KageKoe.app" 3
  status=0
  out="$(kk_check_leftovers "${d}/KageKoe.app" 2>&1)" || status=$?
  assert_eq "com app instalado: segue" 0 "${status}"
  case "${out}" in
    *"${old}"*"${new}"*"Guarde os backups até esta instalação terminar com [ok]"*"${new}") pass ;;
    *) fail "aviso de backup: ${out}" ;;
  esac
}

# Roda as funções de saída num processo filho cuja saída vai para um pipe já fechado, como em
# `just install-macos 2>&1 | tee log` com o tee morto pelo Ctrl+C.
# $1: modo (sinal | echo | chave); $2: diretório.
run_with_closed_pipe() {
  local child="${WORK}/filho.sh"
  cat >"${child}" <<'EOF'
set -euo pipefail
source "$1/lib/macos-codesign.sh"
source "$1/lib/macos-install.sh"
mode="$2" d="$3"
kk_as_admin() { "$@"; }
APP_NEW="${d}/new" APP_DST="${d}/dst" APP_BACKUP="${d}/backup" BIN_DIR="${d}/bin" STAGE_DIR=""
HAD_PREVIOUS=1 SWAP_STARTED=1 COMMITTED=0 TMP_DIR="${d}/chaves"
if [[ "${mode}" == chave ]]; then
  kk_trap_exit kk_finish_codesign
else
  kk_trap_exit kk_finish_install
  mv "${APP_DST}" "${APP_BACKUP}"
fi
tries=0
until [[ -e "${d}/fechado" ]]; do
  tries=$((tries + 1))
  [[ "${tries}" -lt 100 ]] || exit 98
  sleep 0.1
done
if [[ "${mode}" == sinal ]]; then kill -TERM $$; fi
echo "o leitor já morreu"
echo "não deveria chegar aqui" >"${d}/continuou"
EOF
  /bin/bash "${child}" "${SCRIPTS_DIR}" "$1" "$2" 2>&1 | {
    exec 0<&-
    : >"$2/fechado"
  } || true
}

test_closed_pipe() {
  local mode d
  for mode in sinal echo; do
    d="${WORK}/pipe-${mode}"
    make_app "${d}/dst" 1
    make_app "${d}/new" 2
    run_with_closed_pipe "${mode}" "${d}"
    assert_eq "pipe fechado (${mode}): o app anterior volta" 1 "$(cat "${d}/dst/versao" 2>/dev/null || true)"
    assert_fails "pipe fechado (${mode}): o backup não fica para trás" kk_exists "${d}/backup"
    assert_fails "pipe fechado (${mode}): o script para" kk_exists "${d}/continuou"
  done
  d="${WORK}/pipe-chave"
  mkdir -p "${d}/chaves"
  echo "chave de mentira" >"${d}/chaves/dev.key"
  run_with_closed_pipe chave "${d}"
  assert_fails "pipe fechado: a chave do setup é apagada" kk_exists "${d}/chaves"
}

# --- Critério 5: processos ---------------------------------------------------------------------

ALL_NAMES="KageKoe
kage-core
kage
kage-worker-stt"

test_match_processes() {
  local table
  table="  502   10 /Applications/KageKoe.app/Contents/MacOS/KageKoe
  502   11 kage-core
  501   12 /opt/kage-core
  502   13 /Volumes/com espaco/kage
  502   14 /usr/bin/kage-core-outro
  502   15 vim kage"
  assert_eq "só os do usuário e com o nome exato" "10 KageKoe
11 kage-core
13 kage" "$(printf '%s\n' "${table}" | kk_match_processes 502 "${ALL_NAMES}")"
}

# Processos falsos: cada arquivo em FAKE é "pid"; o TERM apaga o arquivo, salvo se ele teimar.
test_stop_processes() {
  local out status
  FAKE="${WORK}/procs"
  mkdir -p "${FAKE}"
  kk_list_processes() {
    local f
    for f in "${FAKE}"/pid-*; do
      if [[ -f "${f}" ]]; then echo "502 ${f##*-} $(cat "${f}")"; fi
    done
  }
  kk_send_term() {
    echo "$1" >>"${FAKE}/sinais"
    if [[ "$1" != 99 ]]; then rm -f "${FAKE}/pid-$1"; fi
  }
  kk_wait_second() { echo x >>"${FAKE}/esperas"; }

  assert_ok "sem processos, termina na hora" kk_stop_processes 502 "${ALL_NAMES}" 10
  assert_fails "e sem esperar" test -e "${FAKE}/esperas"

  echo /a/kage-worker-stt >"${FAKE}/pid-1"
  echo /a/kage-core >"${FAKE}/pid-2"
  assert_ok "encerra todos" kk_stop_processes 502 "${ALL_NAMES}" 10
  assert_eq "o worker por último" "2
1" "$(cat "${FAKE}/sinais")"

  rm -f "${FAKE}/sinais" "${FAKE}/esperas"
  echo /a/kage-core >"${FAKE}/pid-99"
  status=0
  out="$(kk_stop_processes 502 "${ALL_NAMES}" 10)" || status=$?
  assert_eq "processo teimoso: para com erro" 1 "${status}"
  assert_eq "e diz qual é" "99 kage-core" "${out}"
  assert_eq "um TERM só" "99" "$(cat "${FAKE}/sinais")"
  assert_eq "espera 10 vezes" 10 "$(kk_count_lines "$(cat "${FAKE}/esperas")")"

  kk_list_processes() { return 1; }
  status=0
  kk_stop_processes 502 "${ALL_NAMES}" 10 || status=$?
  assert_eq "falha ao listar não vira 'nenhum processo'" 2 "${status}"
}

# --- Critério 6: links -------------------------------------------------------------------------

test_links() {
  local d="${WORK}/links" app bin
  app="${d}/KageKoe.app"
  bin="${d}/bin"
  kk_as_admin() { "$@"; }
  mkdir -p "${app}/Contents/MacOS"
  kk_sync_links "${bin}" "${app}" >/dev/null
  assert_fails "sem CLIs no bundle, não cria nem a pasta" kk_exists "${bin}"

  echo x >"${app}/Contents/MacOS/kage-core"
  chmod +x "${app}/Contents/MacOS/kage-core"
  kk_sync_links "${bin}" "${app}" >/dev/null
  assert_eq "link do kage-core" "${app}/Contents/MacOS/kage-core" "$(readlink "${bin}/kage-core")"
  assert_fails "sem link para o kage ausente" kk_exists "${bin}/kage"
  assert_eq "repetir não muda nada" "" "$(kk_sync_links "${bin}" "${app}")"

  ln -sfn "${app}/Contents/Antigo/kage-core" "${bin}/kage-core"
  kk_sync_links "${bin}" "${app}" >/dev/null
  assert_eq "link nosso antigo é atualizado" "${app}/Contents/MacOS/kage-core" "$(readlink "${bin}/kage-core")"

  cp "${app}/Contents/MacOS/kage-core" "${app}/Contents/MacOS/kage"
  echo "de terceiros" >"${bin}/kage"
  kk_sync_links "${bin}" "${app}" >/dev/null 2>&1
  assert_eq "arquivo de terceiros fica" "de terceiros" "$(cat "${bin}/kage")"
  rm -f "${bin}/kage"
  ln -s "${d}/nao-existe" "${bin}/kage"
  kk_sync_links "${bin}" "${app}" >/dev/null 2>&1
  assert_eq "link de terceiros fica, mesmo quebrado" "${d}/nao-existe" "$(readlink "${bin}/kage")"

  rm -f "${app}/Contents/MacOS/kage-core"
  kk_sync_links "${bin}" "${app}" >/dev/null 2>&1
  assert_fails "link nosso sem binário é removido" kk_exists "${bin}/kage-core"
}

# --- T51: montagem do bundle -------------------------------------------------------------------

test_assets() {
  local d="${WORK}/assets"
  local model="_system/models/silero-vad/silero_vad.onnx" downloaded="_system/models/silero-vad-v5/silero_vad.onnx"
  mkdir -p "${d}/_system/models/silero-vad-v5" "${d}/_system/models/silero-vad"
  assert_eq "sem modelo, cita o lugar do fetch-vad-assets.sh" "${d}/${model}" "$(kk_asset_path "${d}" silero)"
  echo abc >"${d}/${downloaded}"
  assert_eq "modelo do 'models download'" "${d}/${downloaded}" "$(kk_asset_path "${d}" silero)"
  echo abc >"${d}/${model}"
  assert_eq "o primeiro lugar vence" "${d}/${model}" "$(kk_asset_path "${d}" silero)"
  assert_ok "SHA-256 certo" kk_check_sha256 "${d}/${model}" \
    edeaaff3f1774ad2888673770c6d64097e391bc362d7d6fb34982ddf0efd18cb
  assert_fails "modelo trocado" kk_check_asset "${d}/${model}" silero
  assert_fails "ONNX Runtime trocada" kk_check_asset "${d}/${model}" ort
  assert_fails "arquivo ausente" kk_check_asset "${d}/nada" ort
}

test_info_plist() {
  local tauri="${REPO_DIR}/apps/desktop/src-tauri" out="${WORK}/Info.plist" pair key
  assert_ok "monta o Info.plist" kk_write_info_plist "${tauri}/Info.plist" "${tauri}/tauri.conf.json" "${out}"
  for pair in "CFBundleIdentifier=${KK_APP_ID}" CFBundleExecutable=KageKoe CFBundleName=KageKoe \
    CFBundlePackageType=APPL CFBundleIconFile=icon.icns LSMinimumSystemVersion=14.2 LSUIElement=true \
    NSSupportsSuddenTermination=false; do
    key="${pair%%=*}"
    assert_eq "${key}" "${pair#*=}" "$(kk_plist_value "${out}" "${key}")"
  done
  for key in CFBundleVersion CFBundleShortVersionString; do
    assert_eq "${key}" "$(kk_plist_value "${tauri}/tauri.conf.json" version)" "$(kk_plist_value "${out}" "${key}")"
  done
  for key in NSMicrophoneUsageDescription NSAudioCaptureUsageDescription NSSpeechRecognitionUsageDescription; do
    assert_ok "${key} presente" test -n "$(kk_plist_value "${out}" "${key}")"
  done
  assert_fails "chave repetida no Info.plist do repositório" \
    kk_write_info_plist "${out}" "${tauri}/tauri.conf.json" "${WORK}/repetido.plist" 2>/dev/null
}

test_icns() {
  mkdir "${WORK}/icone"
  assert_ok "gera o ícone" kk_make_icns "${REPO_DIR}/apps/desktop/src-tauri/icons/icon.png" "${WORK}/icon.icns" "${WORK}/icone"
  case "$(/usr/bin/file -b "${WORK}/icon.icns")" in
    *"icon"*) pass ;;
    *) fail "o .icns não é um ícone" ;;
  esac
}

# Um bundle de mentira: cada "Mach-O" é um texto, e as funções do otool leem estas variáveis.
fake_app() {
  local app="$1" file
  mkdir -p "${app}/Contents/MacOS" "${app}/Contents/Helpers" "${app}/Contents/Frameworks" "${app}/Contents/Resources"
  while IFS= read -r file; do
    echo "Mach-O /index.html /assets/index-abc.js" >"${app}/Contents/${file}"
    chmod +x "${app}/Contents/${file}"
  done <<<"${KK_BUNDLE_CODE}"
  echo icone >"${app}/Contents/Resources/icon.icns"
  echo modelo >"${app}/Contents/Resources/silero_vad.onnx"
  kk_write_info_plist "${REPO_DIR}/apps/desktop/src-tauri/Info.plist" \
    "${REPO_DIR}/apps/desktop/src-tauri/tauri.conf.json" "${app}/Contents/Info.plist"
}

# Confere o bundle $1 e espera um problema com o texto $2, e só um.
assert_problem() {
  local out status=0
  out="$(kk_check_bundle "$1" "${DIST}" 2>&1)" || status=$?
  assert_eq "o bundle com '$2' é recusado" 1 "${status}"
  assert_eq "um problema só: $2" 1 "$(kk_count_lines "${out}")"
  case "${out}" in
    *"$2"*) pass ;;
    *) fail "esperava '$2', veio: ${out}" ;;
  esac
}

test_check_bundle() {
  local app="${WORK}/bundle/KageKoe.app" exe
  DIST="${WORK}/bundle/dist"
  mkdir -p "${DIST}/assets"
  echo x >"${DIST}/index.html"
  echo x >"${DIST}/assets/index-abc.js"
  fake_app "${app}"
  exe="${app}/Contents/MacOS/kage-core"

  kk_describe_file() { head -c 6 "$1"; }
  ARCHS=arm64
  kk_macho_archs() { echo "${ARCHS}"; }
  LINK="" RPATH="" MINOS=14.2 PLIST_SECTION="" TARGET=kage-core
  kk_macho_links() {
    printf '%s:\n' "$1"
    printf '\t%s (compatibility version 1.0.0, current version 1.0.0)\n' \
      /usr/lib/libSystem.B.dylib "/System/Library/Frameworks/AppKit.framework/Versions/C/AppKit"
    if [[ "$1" == *.dylib ]]; then
      printf '\t@rpath/libonnxruntime.1.20.1.dylib (compatibility version 0.0.0, current version 1.20.1)\n'
    fi
    if [[ -n "${LINK}" && "$1" == */"${TARGET}" ]]; then
      printf '\t%s (compatibility version 1.0.0, current version 1.0.0, weak)\n' "${LINK}"
    fi
  }
  kk_macho_commands() {
    printf 'Load command 1\n      cmd LC_BUILD_VERSION\n  cmdsize 32\n platform 1\n    minos %s\n      sdk 26.0\n' "${MINOS}"
    printf 'Load command 2\n          cmd LC_RPATH\n      cmdsize 32\n         path /usr/lib/swift (offset 12)\n'
    if [[ "$1" == *.dylib ]]; then
      printf '          cmd LC_RPATH\n      cmdsize 32\n         path @loader_path (offset 12)\n'
    fi
    if [[ -n "${RPATH}" && "$1" == */"${TARGET}" ]]; then
      printf '          cmd LC_RPATH\n      cmdsize 32\n         path %s (offset 12)\n' "${RPATH}"
    fi
    if [[ -n "${PLIST_SECTION}" && "$1" == */KageKoe ]]; then echo "  sectname __info_plist"; fi
  }

  assert_ok "bundle completo" kk_check_bundle "${app}" "${DIST}"
  for LINK in /opt/homebrew/opt/libomp/lib/libomp.dylib "${REPO_DIR}/target/release/libx y.dylib" \
    @rpath/libonnxruntime.1.20.1.dylib @rpath/libswift_Concurrency.dylib libx.dylib; do
    assert_problem "${app}" "MacOS/kage-core: depende de ${LINK}"
  done
  LINK=""
  for RPATH in "${REPO_DIR}/target/release" @loader_path @executable_path/../Frameworks \
    /Applications/Xcode.app/Contents/Developer/Toolchains/XcodeDefault.xctoolchain/usr/lib/swift-5.5/macosx; do
    assert_problem "${app}" "MacOS/kage-core: rpath ${RPATH}"
  done
  RPATH=""
  PLIST_SECTION=1
  assert_problem "${app}" "sem custom-protocol"
  PLIST_SECTION=""
  echo x >"${DIST}/assets/index-novo.js"
  assert_problem "${app}" "não embute /assets/index-novo.js"
  rm -f "${DIST}/assets/index-novo.js"
  chmod -x "${exe}"
  assert_problem "${app}" "MacOS/kage-core: sem permissão de execução"
  chmod +x "${exe}"
  echo "Mach-O" >"${app}/Contents/Frameworks/libextra.dylib"
  chmod +x "${app}/Contents/Frameworks/libextra.dylib"
  assert_fails "biblioteca a mais" kk_check_bundle "${app}" "${DIST}"
  rm -f "${app}/Contents/Frameworks/libextra.dylib"
  mv "${app}/Contents/Resources/silero_vad.onnx" "${WORK}/bundle/modelo"
  assert_problem "${app}" "falta Resources/silero_vad.onnx"
  mv "${WORK}/bundle/modelo" "${app}/Contents/Resources/silero_vad.onnx"
  ln -s /tmp "${app}/Contents/Resources/link"
  assert_problem "${app}" "links simbólicos"
  rm -f "${app}/Contents/Resources/link"
  ARCHS="x86_64 arm64"
  assert_fails "binário universal ou de Intel" kk_check_bundle "${app}" "${DIST}"
  ARCHS=arm64 MINOS=15.0
  assert_fails "exige um macOS mais novo" kk_check_bundle "${app}" "${DIST}"
  MINOS=""
  assert_fails "sem versão mínima" kk_check_bundle "${app}" "${DIST}"
  MINOS=14.0
  assert_ok "de volta ao normal" kk_check_bundle "${app}" "${DIST}"

  # O que o instalador lê e assina deste bundle.
  assert_eq "ordem de assinatura do bundle" "${app}/Contents/Frameworks/libonnxruntime.dylib
${app}/Contents/Helpers/kage-worker-stt
${app}/Contents/MacOS/kage
${app}/Contents/MacOS/kage-core
${app}" "$(kk_signing_order "${app}")"
  kk_as_admin() { "$@"; }
  kk_sync_links "${WORK}/bundle/bin" "${app}" >/dev/null
  assert_eq "link do kage" "${app}/Contents/MacOS/kage" "$(readlink "${WORK}/bundle/bin/kage")"
}

test_versions() {
  assert_ok "igual" kk_version_at_most 14.2 14.2
  assert_ok "maior com menos dígitos" kk_version_at_most 14.2 14.10
  assert_ok "versão principal menor" kk_version_at_most 13.3 14.2
  assert_fails "14.3 é mais novo" kk_version_at_most 14.3 14.2
  assert_fails "26.0 é mais novo" kk_version_at_most 26.0 14.2
  assert_fails "vazia" kk_version_at_most "" 14.2
}

test_replace_bundle() {
  local d="${WORK}/troca"
  mkdir -p "${d}/tmp"
  make_app "${d}/novo" 1
  assert_ok "primeira montagem" kk_replace_bundle "${d}/novo" "${d}/app" "${d}/tmp"
  make_app "${d}/novo" 2
  assert_ok "troca" kk_replace_bundle "${d}/novo" "${d}/app" "${d}/tmp"
  assert_eq "o novo no lugar" 2 "$(cat "${d}/app/versao")"
  mv "${d}/tmp/anterior.app" "${d}/guardado"
  assert_fails "sem o novo, falha" kk_replace_bundle "${d}/nao-existe" "${d}/app" "${d}/tmp"
  assert_eq "e o anterior volta" 2 "$(cat "${d}/app/versao")"
}

# --- Critério 7: lint, sem executar os scripts -------------------------------------------------

test_lint() {
  local file code
  for file in "${SCRIPTS_DIR}"/{build,install}-macos.sh "${SCRIPTS_DIR}/setup-macos-codesign.sh" "${SCRIPTS_DIR}"/lib/*.sh "${SCRIPTS_DIR}"/tests/*.sh; do
    assert_ok "bash -n ${file}" /bin/bash -n "${file}"
    if command -v shellcheck >/dev/null 2>&1; then
      assert_ok "shellcheck ${file}" shellcheck -x -P "${REPO_DIR}" "${file}"
    else
      echo "[aviso] shellcheck ausente; ${file} não foi analisado." >&2
    fi
  done
  code="$(grep -hv '^ *#' "${SCRIPTS_DIR}"/build-macos.sh "${SCRIPTS_DIR}"/install-macos.sh "${SCRIPTS_DIR}"/lib/*.sh)"
  assert_eq "nenhum KILL" "" "$(printf '%s\n' "${code}" | grep -E 'kill +-(KILL|9)|pkill|killall' || true)"
  assert_eq "--deep só para verificar" "" "$(printf '%s\n' "${code}" | grep -e '--deep' | grep -v -e '--verify' || true)"
  assert_eq "um único rm -rf, o protegido" 1 "$(printf '%s\n' "${code}" | grep -c 'rm -rf')"
  assert_eq "o build não baixa nada" "" "$(grep -v '^ *#' "${SCRIPTS_DIR}/build-macos.sh" | grep -E 'curl|wget' || true)"
  if command -v plutil >/dev/null 2>&1; then
    for file in apps/desktop/src-tauri/{entitlements,entitlements-cli,Info}.plist apps/cli/macos/Info.plist \
      crates/core/kage-core-cli/macos/Info.plist; do
      assert_ok "plutil ${file}" plutil -lint -s "${REPO_DIR}/${file}"
    done
  fi
}

test_identities
test_cert_decision
test_cert_name
test_extract_pem
test_generate_p12
test_assets
test_versions
test_replace_bundle
if command -v plutil >/dev/null 2>&1; then
  test_info_plist
  test_icns
  test_check_bundle
  test_signing_order
else
  echo "[aviso] plutil ausente; a montagem e a ordem de assinatura não foram testadas." >&2
fi
test_signing_profile
test_entitlements
test_requirement
test_removable_path
test_remove_guard
test_install_copy
test_swap_and_rollback
test_leftovers
test_closed_pipe
test_match_processes
test_stop_processes
test_links
test_lint

echo "${PASSED} verificações passaram, ${FAILED} falharam."
[[ "${FAILED}" -eq 0 ]]
