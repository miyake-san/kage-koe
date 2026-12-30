# shellcheck shell=bash
# Funções de montagem e conferência do KageKoe.app usadas por build-macos.sh.
# Quem inclui este arquivo inclui antes o macos-codesign.sh (kk_describe_file, kk_plist_value).
# Compatível com o bash 3.2 do macOS. Testes: scripts/tests/run.sh.

# ONNX Runtime 1.20.1 (osx-arm64) e Silero VAD v5, baixados pelo fetch-vad-assets.sh. Os valores
# foram calculados em 2026-12-30 dos arquivos de ~/kage-teste/_system, os que o mantenedor já usava
# nos testes em hardware; não vieram de uma lista publicada pelos projetos.
KK_ORT_SHA256="530cdb5a0de774677d369a83ec8912b0242e9769acd12d34b61412ee6ae368ae"
KK_SILERO_SHA256="f6f4407b41e05e277e7f5cfd9b9ae957b1dfe763c6076a934734c0b448e09b31"

# Os executáveis e bibliotecas do bundle, a partir de Contents, em ordem. Nem mais, nem menos.
KK_BUNDLE_CODE="Frameworks/libonnxruntime.dylib
Helpers/kage-worker-stt
MacOS/KageKoe
MacOS/kage
MacOS/kage-core"

# Imprime o caminho da ONNX Runtime ou do modelo ($2: ort | silero) no workspace $1.
# O modelo tem dois lugares possíveis, na ordem em que o app procura (config.rs).
kk_asset_path() {
  local system="$1/_system"
  if [[ "$2" == "ort" ]]; then
    printf '%s\n' "${system}/runtimes/onnxruntime/libonnxruntime.dylib"
  elif [[ ! -f "${system}/models/silero-vad/silero_vad.onnx" \
    && -f "${system}/models/silero-vad-v5/silero_vad.onnx" ]]; then
    printf '%s\n' "${system}/models/silero-vad-v5/silero_vad.onnx"
  else
    printf '%s\n' "${system}/models/silero-vad/silero_vad.onnx"
  fi
}

# Confere o arquivo $1 contra o SHA-256 $2.
kk_check_sha256() {
  local actual
  if [[ ! -f "$1" ]]; then
    echo "[erro] Falta o arquivo: $1" >&2
    return 1
  fi
  actual="$(shasum -a 256 <"$1" | awk '{ print $1 }')" || return 1
  if [[ "${actual}" != "$2" ]]; then
    echo "[erro] $1 não é o arquivo esperado." >&2
    echo "  esperado: $2" >&2
    echo "  obtido:   ${actual}" >&2
    return 1
  fi
}

# Confere a ONNX Runtime ou o modelo ($2: ort | silero) no arquivo $1.
kk_check_asset() {
  case "$2" in
    ort) kk_check_sha256 "$1" "${KK_ORT_SHA256}" ;;
    silero) kk_check_sha256 "$1" "${KK_SILERO_SHA256}" ;;
    *) return 1 ;;
  esac
}

# Escreve em $3 o Info.plist do bundle: o do repositório ($1) mais o que vem do tauri.conf.json ($2).
kk_write_info_plist() {
  local base="$1" conf="$2" out="$3" identifier name version minimum key value
  identifier="$(kk_plist_value "${conf}" identifier)" || return 1
  name="$(kk_plist_value "${conf}" productName)" || return 1
  version="$(kk_plist_value "${conf}" version)" || return 1
  minimum="$(kk_plist_value "${conf}" bundle.macOS.minimumSystemVersion)" || return 1
  cp "${base}" "${out}" || return 1
  while read -r key value; do
    # `insert` falha se a chave já existir: o Info.plist do repositório não pode divergir em silêncio.
    plutil -insert "${key}" -string "${value}" "${out}" || return 1
  done <<EOF
CFBundleDevelopmentRegion pt-BR
CFBundleDisplayName ${name}
CFBundleExecutable KageKoe
CFBundleIconFile icon.icns
CFBundleIdentifier ${identifier}
CFBundleInfoDictionaryVersion 6.0
CFBundleName ${name}
CFBundlePackageType APPL
CFBundleShortVersionString ${version}
CFBundleVersion ${version}
LSMinimumSystemVersion ${minimum}
EOF
  plutil -insert NSHighResolutionCapable -bool true "${out}" || return 1
  plutil -lint -s "${out}"
}

# Gera o .icns $2 a partir do PNG $1 (512 px). $3: pasta temporária.
kk_make_icns() {
  local png="$1" out="$2" set="$3/icon.iconset" size
  mkdir "${set}" || return 1
  for size in 16 32 128 256; do
    sips -z "${size}" "${size}" "${png}" --out "${set}/icon_${size}x${size}.png" >/dev/null || return 1
    sips -z "$((size * 2))" "$((size * 2))" "${png}" --out "${set}/icon_${size}x${size}@2x.png" >/dev/null || return 1
  done
  sips -z 512 512 "${png}" --out "${set}/icon_512x512.png" >/dev/null || return 1
  iconutil -c icns "${set}" -o "${out}"
}

# --- Conferência -------------------------------------------------------------------------------

# Os testes trocam estas três funções.
kk_macho_archs() { lipo -archs "$1"; }
kk_macho_links() { otool -L "$1"; }
kk_macho_commands() { otool -l "$1"; }

# Lê `otool -L` e imprime as bibliotecas que não são do macOS. A 1ª linha é o nome do arquivo.
kk_foreign_links() {
  awk 'NR > 1 { sub(/^[ \t]+/, ""); sub(/ \(compatibility version.*$/, ""); print }' \
    | grep -vE '^(/usr/lib|/System/Library)/' || true
}

# Lê `otool -l` e imprime os rpaths.
kk_rpaths() {
  awk '$1 == "cmd" { rpath = ($2 == "LC_RPATH") }
    rpath && $1 == "path" { sub(/^ *path /, ""); sub(/ \(offset [0-9]+\)$/, ""); print }'
}

# Lê `otool -l` e imprime a versão mínima do macOS.
kk_minimum_macos() {
  awk '$1 == "cmd" { build = ($2 == "LC_BUILD_VERSION") } build && $1 == "minos" { print $2; exit }'
}

# Verdadeiro se a versão $1 é menor ou igual a $2 (formato X.Y).
kk_version_at_most() {
  awk -v a="$1" -v b="$2" 'BEGIN {
    split(a, x, "."); split(b, y, ".")
    exit !(a != "" && (x[1] + 0 < y[1] + 0 || (x[1] + 0 == y[1] + 0 && x[2] + 0 <= y[2] + 0)))
  }'
}

# Imprime o que impede o Mach-O $1 de funcionar em outro Mac com o macOS $2. $3: nome para exibir.
# O app e o kage-core rodam sem validação de bibliotecas: um caminho fora do macOS seria também uma
# porta para carregar código de terceiros.
kk_macho_problems() {
  local file="$1" minimum="$2" name="$3" archs links commands minos item
  archs="$(kk_macho_archs "${file}")" || return 1
  links="$(kk_macho_links "${file}")" || return 1
  commands="$(kk_macho_commands "${file}")" || return 1
  [[ "${archs}" == "arm64" ]] || echo "${name}: arquitetura '${archs}', esperada arm64"
  minos="$(printf '%s\n' "${commands}" | kk_minimum_macos)"
  kk_version_at_most "${minos}" "${minimum}" \
    || echo "${name}: exige o macOS '${minos}', mais novo que o ${minimum}"
  while IFS= read -r item; do
    case "${name}:${item}" in
      *:) ;;
      # O nome da própria biblioteca (LC_ID_DYLIB), que não é usado para carregá-la.
      Frameworks/libonnxruntime.dylib:@rpath/libonnxruntime.*.dylib) ;;
      *) echo "${name}: depende de ${item}" ;;
    esac
  done <<<"$(printf '%s\n' "${links}" | kk_foreign_links)"
  while IFS= read -r item; do
    case "${name}:${item}" in
      *: | *:/usr/lib/swift) ;;
      Frameworks/libonnxruntime.dylib:@loader_path) ;;
      *) echo "${name}: rpath ${item}" ;;
    esac
  done <<<"$(printf '%s\n' "${commands}" | kk_rpaths)"
}

# Imprime o que indica um executável do app ($1) compilado em desenvolvimento ou com outra interface.
# $2: ui/dist. Sem `custom-protocol`, o Tauri embute o Info.plist no executável; com ele, não.
kk_production_problems() {
  local exe="$1" dist="$2" commands file files
  commands="$(kk_macho_commands "${exe}")" || return 1
  case "${commands}" in
    *__info_plist*) echo "MacOS/KageKoe: compilado em modo de desenvolvimento (sem custom-protocol)" ;;
  esac
  files="$(find "${dist}" -type f -print)" || return 1
  [[ -n "${files}" ]] || echo "interface vazia: ${dist}"
  while IFS= read -r file; do
    # O nome dos arquivos de assets/ leva o hash do conteúdo.
    LC_ALL=C grep -aqF -- "${file#"${dist}"}" "${exe}" \
      || echo "MacOS/KageKoe: não embute ${file#"${dist}"}"
  done <<<"${files}"
}

# Imprime os problemas do bundle $1, um por linha. $2: ui/dist; $3: versão mínima do macOS.
kk_bundle_problems() {
  local app="$1" dist="$2" minimum="$3" contents="$1/Contents" files file name code=""
  files="$(find "${contents}" -type f -print)" || return 1
  while IFS= read -r file; do
    name="${file#"${contents}/"}"
    case "$(kk_describe_file "${file}")" in
      *Mach-O*) ;;
      *) continue ;;
    esac
    code="${code}${name}"$'\n'
    kk_macho_problems "${file}" "${minimum}" "${name}" || echo "${name}: não consegui ler"
    [[ -x "${file}" ]] || echo "${name}: sem permissão de execução"
  done <<<"${files}"
  code="$(printf '%s' "${code}" | LC_ALL=C sort)"
  if [[ "${code}" != "${KK_BUNDLE_CODE}" ]]; then
    echo "executáveis e bibliotecas diferentes do esperado:" "${code//$'\n'/, }"
  fi
  for name in Resources/icon.icns Resources/silero_vad.onnx; do
    [[ -s "${contents}/${name}" ]] || echo "falta ${name}"
  done
  [[ -z "$(find "${app}" -type l -print)" ]] || echo "há links simbólicos no bundle"
  kk_production_problems "${contents}/MacOS/KageKoe" "${dist}" || echo "MacOS/KageKoe: não consegui ler"
}

# Confere o bundle $1 inteiro. $2: ui/dist. Retorna 1 e lista os problemas no stderr.
kk_check_bundle() {
  local minimum problems
  minimum="$(kk_plist_value "$1/Contents/Info.plist" LSMinimumSystemVersion)" || return 1
  problems="$(kk_bundle_problems "$1" "$2" "${minimum}")" || return 1
  if [[ -n "${problems}" ]]; then
    printf '%s\n' "${problems}" | sed 's/^/  ✗ /' >&2
    return 1
  fi
}

# Troca o bundle $2 pelo $1, no mesmo volume. $3: pasta temporária para o anterior.
# Se o novo não puder entrar, o anterior volta.
kk_replace_bundle() {
  local new="$1" dst="$2" old="$3/anterior.app"
  if [[ -e "${dst}" || -L "${dst}" ]]; then
    mv "${dst}" "${old}" || return 1
  fi
  if ! mv "${new}" "${dst}"; then
    if [[ -e "${old}" || -L "${old}" ]]; then
      mv "${old}" "${dst}" || echo "[erro] O bundle anterior ficou em ${old}." >&2
    fi
    return 1
  fi
}
