# shellcheck shell=bash
# Funções de instalação usadas por install-macos.sh: caminhos, processos, troca e links.
# Quem inclui este arquivo define `kk_as_admin` (o instalador usa sudo; os testes, nada).
# Compatível com o bash 3.2 do macOS. Testes: scripts/tests/run.sh.

# Só cópias temporárias (`KageKoe.app.new.<id>` e `KageKoe.app.backup.<id>`) podem ser apagadas.
# O app instalado nunca é apagado diretamente: ele é renomeado para backup.
kk_is_removable_path() {
  local re='^/Applications/KageKoe\.app\.(new|backup)\.[0-9]+-[0-9]+$'
  [[ "${1:-}" =~ $re ]]
}

kk_remove_app_copy() {
  if ! kk_is_removable_path "${1:-}"; then
    echo "[erro] Recusado: '${1:-}' não é uma cópia temporária do KageKoe." >&2
    return 1
  fi
  kk_as_admin rm -rf -- "$1"
}

kk_exists() {
  [[ -e "$1" || -L "$1" ]]
}

# --- Processos ---------------------------------------------------------------------------------

# Os testes trocam estas três funções.
kk_list_processes() { ps -ww -x -o uid=,pid=,comm=; }
kk_send_term() { kill -TERM "$1"; }
kk_wait_second() { sleep 1; }

# Lê linhas "uid pid caminho" e imprime "pid nome" dos processos do usuário $1 cujo nome de
# executável está em $2 (um por linha).
kk_match_processes() {
  KK_UID="$1" KK_NAMES="$2" awk '
    BEGIN {
      n = split(ENVIRON["KK_NAMES"], list, "\n")
      for (i = 1; i <= n; i++) if (list[i] != "") wanted[list[i]] = 1
    }
    $1 == ENVIRON["KK_UID"] {
      pid = $2
      name = $0
      sub(/^ *[0-9]+ +[0-9]+ +/, "", name)
      sub(/ +$/, "", name)
      sub(/^.*\//, "", name)
      if (name in wanted) print pid " " name
    }'
}

# Pede o encerramento com TERM e espera até $3 segundos. Nunca usa KILL: isso cortaria uma gravação.
# O kage-worker-stt só recebe TERM depois dos outros, que podem estar terminando de usá-lo.
# Retorna 1 e imprime "pid nome" de quem continuou; retorna 2 se não conseguir listar processos.
kk_stop_processes() {
  local uid="$1" names="$2" timeout="$3"
  local waited=0 signaled=" " listing running others pid name
  while :; do
    listing="$(kk_list_processes)" || return 2
    running="$(printf '%s\n' "${listing}" | kk_match_processes "${uid}" "${names}")" || return 2
    [[ -n "${running}" ]] || return 0
    if [[ "${waited}" -ge "${timeout}" ]]; then
      printf '%s\n' "${running}"
      return 1
    fi
    others="$(printf '%s\n' "${running}" | awk '$2 != "kage-worker-stt"')"
    while read -r pid name; do
      if [[ "${name}" == "kage-worker-stt" && -n "${others}" ]]; then
        continue
      fi
      case "${signaled}" in
        *" ${pid} "*) continue ;;
      esac
      signaled="${signaled}${pid} "
      # Se o processo saiu neste meio-tempo, a próxima listagem confirma.
      kk_send_term "${pid}" 2>/dev/null || true
    done <<<"${running}"
    kk_wait_second
    waited=$((waited + 1))
  done
}

# --- Cópia -------------------------------------------------------------------------------------

# Copia o bundle $1 para $2 como administrador, no estado que o app exige da ONNX Runtime dele: do
# root, sem escrita de mais ninguém e sem listas de acesso. Sem `-p`, cada arquivo já nasce de quem
# copia. Com o `ditto`, nasceria do usuário, que poderia mantê-lo aberto para escrita depois do chown.
kk_install_copy() {
  local src="$1" dst="$2"
  ! kk_exists "${dst}" || return 1
  kk_as_admin cp -R -X "${src}" "${dst}" || return 1
  kk_as_admin chown -R root:wheel "${dst}" || return 1
  kk_as_admin chmod -RN "${dst}" || return 1
  kk_as_admin chmod -R u+w,a+rX,go-w "${dst}"
}

# --- Troca -------------------------------------------------------------------------------------

# $1: novo; $2: destino; $3: backup. Em caso de erro, o chamador usa kk_rollback_app.
kk_swap_app() {
  local new="$1" dst="$2" backup="$3"
  [[ -d "${new}" && ! -L "${new}" ]] || return 1
  ! kk_exists "${backup}" || return 1
  if kk_exists "${dst}"; then
    [[ -d "${dst}" && ! -L "${dst}" ]] || return 1
    kk_as_admin mv "${dst}" "${backup}" || return 1
  fi
  # Se o destino ainda existir, o mv colocaria o app novo dentro dele.
  ! kk_exists "${dst}" || return 1
  kk_as_admin mv "${new}" "${dst}"
}

# Desfaz kk_swap_app em qualquer ponto em que ela tenha parado; repetir não muda nada.
# $4: 1 se havia um app instalado antes da troca. O app novo volta para o caminho temporário.
kk_rollback_app() {
  local new="$1" dst="$2" backup="$3" had_previous="$4"
  if [[ "${had_previous}" -eq 1 ]] && ! kk_exists "${backup}"; then
    # O anterior não chegou a sair do lugar, ou já voltou.
    kk_exists "${dst}"
    return
  fi
  if kk_exists "${dst}"; then
    ! kk_exists "${new}" || return 1
    kk_as_admin mv "${dst}" "${new}" || return 1
  fi
  if [[ "${had_previous}" -eq 1 ]]; then
    kk_as_admin mv "${backup}" "${dst}" || return 1
  fi
}

# Procura sobras de uma instalação interrompida à força (queda de energia, por exemplo).
# Retorna 1 se o app $1 sumiu e há backup: ele precisa voltar antes de uma nova instalação.
kk_check_leftovers() {
  local dst="$1" path newest=""
  # O nome começa pela data, então o último da lista é o mais recente.
  for path in "${dst}".backup.*; do
    if kk_exists "${path}"; then newest="${path}"; fi
  done
  if [[ -n "${newest}" ]] && ! kk_exists "${dst}"; then
    echo "[erro] Uma instalação anterior foi interrompida. Restaure o backup mais recente e rode de novo:" >&2
    echo "  sudo mv '${newest}' '${dst}'" >&2
    return 1
  fi
  for path in "${dst}".backup.* "${dst}".new.*; do
    kk_exists "${path}" || continue
    echo "[aviso] Sobra de uma instalação anterior: ${path}" >&2
  done
  if [[ -n "${newest}" ]]; then
    echo "[aviso] Guarde os backups até esta instalação terminar com [ok]: um deles pode ser o único app bom. O mais recente é ${newest}" >&2
  fi
}

# Saída do install-macos.sh, com sucesso, erro ou sinal: restaura o app se a troca não terminou e
# apaga os temporários. Usa as variáveis globais do instalador, que o shellcheck não vê daqui.
# shellcheck disable=SC2153
kk_finish_install() {
  local status=$?
  # Antes de tudo: nem um segundo Ctrl+C nem um leitor morto (`| tee`) podem parar a restauração.
  trap '' HUP INT TERM PIPE
  trap - EXIT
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

# --- Links das CLIs ----------------------------------------------------------------------------

# $1: link; $2: binário no bundle; $3: app instalado.
# Imprime: create | keep | replace | remove | conflict | none.
kk_link_action() {
  local link="$1" target="$2" app="$3" current available=0
  if [[ -f "${target}" && -x "${target}" ]]; then
    available=1
  fi
  if [[ -L "${link}" ]]; then
    current="$(readlink "${link}")" || return 1
    case "${current}" in
      "${app}/"*)
        if [[ "${available}" -eq 0 ]]; then
          echo remove
        elif [[ "${current}" == "${target}" ]]; then
          echo keep
        else
          echo replace
        fi
        return 0
        ;;
    esac
  fi
  if [[ "${available}" -eq 0 ]]; then
    echo none
  elif kk_exists "${link}"; then
    echo conflict
  else
    echo create
  fi
}

# Ajusta os links em $1 para as CLIs presentes no app $2. Um arquivo de terceiros gera só um aviso.
kk_sync_links() {
  local bin_dir="$1" app="$2" name link target action
  for name in kage-core kage; do
    link="${bin_dir}/${name}"
    target="${app}/Contents/MacOS/${name}"
    action="$(kk_link_action "${link}" "${target}" "${app}")" || return 1
    case "${action}" in
      create)
        kk_as_admin mkdir -p "${bin_dir}" || return 1
        kk_as_admin ln -s "${target}" "${link}" || return 1
        echo "[ok] Link criado: ${link}"
        ;;
      replace)
        kk_as_admin ln -sfn "${target}" "${link}" || return 1
        echo "[ok] Link atualizado: ${link}"
        ;;
      remove)
        kk_as_admin rm -f "${link}" || return 1
        echo "[ok] Link removido (o binário não está no app): ${link}"
        ;;
      conflict)
        echo "[aviso] ${link} já existe e não é um link do KageKoe; mantido como está." >&2
        ;;
    esac
  done
}
