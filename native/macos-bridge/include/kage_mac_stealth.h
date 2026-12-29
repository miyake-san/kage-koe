// kage_mac_stealth.h — Funções C-ABI exportadas por `KageMacStealth` (Swift `@_cdecl`) para
// `apps/desktop`. Usa AppKit: PROIBIDO linkar no Core (ADR-0004).
// Origem: docs/rfcs/01-audio-stealth.md §3.4.1 e §3.5.4.B.
//
// THREADS
// - Toda função pode ser chamada de qualquer thread. O trabalho de AppKit roda na principal: direto,
//   se a chamada já vem dela; senão, a chamada ESPERA a principal executá-lo.
// - Por isso, fora da principal: não chame segurando um lock que a principal possa querer, nem
//   antes de o loop do app rodar ou depois de ele acabar (a espera não teria fim).
//
// ÍCONE DA BARRA DE MENUS: não é tratado aqui; é do Rust/Tauri.
#pragma once
#include <stdbool.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef enum KageStealthStatus {
    KAGE_STEALTH_OK = 0,
    /// Ponteiro obrigatório nulo.
    KAGE_STEALTH_ERR_INVALID_ARG = -1,
    /// Ainda não existe `NSApplication`. A ponte não a cria, para não tomar o lugar da do Tauri.
    KAGE_STEALTH_ERR_NO_APP = -2,
    /// O ponteiro não é de uma janela viva deste app.
    KAGE_STEALTH_ERR_WINDOW_NOT_FOUND = -3,
    /// O HUD não foi criado, ou já foi destruído.
    KAGE_STEALTH_ERR_NO_HUD = -4,
    /// O observador já está ligado; desligue-o antes de trocar o callback ou o contexto.
    KAGE_STEALTH_ERR_ALREADY_RUNNING = -5
} KageStealthStatus;

// ---- Janelas ------------------------------------------------------------------------------------

/// Protege a `NSWindow*` dada pelo Tauri (`ns_window()`): `sharingType = .none`, presente em todos
/// os espaços e ao lado de telas cheias, fora do Cmd+`. Não mostra nem esconde a janela.
/// O ponteiro é só comparado com as janelas do app, nunca seguido: um inválido devolve erro.
///
/// LIMITE: no macOS 15+ quem captura a tela inteira com ScreenCaptureKit pode ignorar
/// `sharingType`. A garantia é a janela estar escondida.
int32_t kage_stealth_protect_window(void* ns_window);

/// Esconde todas as janelas do app, inclusive o HUD e as auxiliares, menos o ícone da barra de
/// menus. Ao retornar, elas já estão escondidas. Nenhuma volta sozinha: só com um novo pedido para
/// mostrar. Não encerra um diálogo modal em curso, só o esconde. Sem `NSApplication`, devolve OK.
int32_t kage_stealth_hide_all(void);

// ---- HUD (um por app) ---------------------------------------------------------------------------

/// Cria o painel, escondido. Se já existe, devolve OK e não muda nada.
int32_t kage_stealth_hud_create(void);

/// Mostra o painel sem ativar o app nem tirar o foco de ninguém. Não consulta o observador: quem
/// decide se é seguro mostrar é o Rust.
int32_t kage_stealth_hud_show(void);

int32_t kage_stealth_hud_hide(void);

/// Esconde e libera o painel. Sem HUD, devolve OK.
int32_t kage_stealth_hud_destroy(void);

// ---- Observador de compartilhamento de tela -----------------------------------------------------
//
// É UMA HEURÍSTICA E PODE FALHAR nos dois sentidos. Olha, uma vez por segundo, só metadados públicos
// (dono, camada e tamanho das janelas; nomes de processos), sem pedir Gravação de Tela. Reconhece:
//   - Zoom: o processo auxiliar `CptHost`, que existe enquanto se compartilha;
//   - Zoom e Teams: uma moldura do próprio app cobrindo um monitor;
//   - navegadores Chromium: a barra "está compartilhando sua tela";
//   - captura do sistema (Cmd+Shift+5): o processo `screencaptureui`, que pode demorar a sair.
// NÃO reconhece Safari, Firefox, OBS, Slack, Discord, AirPlay nem Compartilhamento de Tela do macOS,
// e uma atualização desses apps pode quebrar o resto. "Não detectado" não quer dizer "seguro".
//
// QUANDO LIGAR: é o Rust que liga ao mostrar uma janela e desliga quando não há mais nenhuma. A ponte
// não faz isso sozinha: `kage_stealth_hide_all` não desliga o observador.

typedef enum KageStealthShareState {
    /// Observador desligado: não se sabe.
    KAGE_STEALTH_SHARE_UNKNOWN = 0,
    KAGE_STEALTH_SHARE_NOT_DETECTED = 1,
    KAGE_STEALTH_SHARE_LIKELY = 2
} KageStealthShareState;

/// Chamado na thread principal, só quando o estado muda. Deve ser rápido. Pode chamar qualquer função
/// deste header, inclusive `kage_stealth_hide_all` e `kage_stealth_share_watcher_stop`.
typedef void (*KageStealthShareCallback)(void* user_data, bool sharing_likely);

/// Faz a primeira leitura antes de retornar (o estado já pode ser consultado) e liga o observador. O
/// ponto de partida é "não detectado": se já houver compartilhamento, o callback vem em seguida.
/// `user_data` pode ser NULL e precisa valer até `kage_stealth_share_watcher_stop` retornar.
int32_t kage_stealth_share_watcher_start(KageStealthShareCallback callback, void* user_data);

/// Desliga. Depois do retorno nenhum callback é chamado, e `user_data` pode ser liberado (se a
/// chamada vier de dentro do callback, só depois que ele terminar). Já desligado, devolve OK.
int32_t kage_stealth_share_watcher_stop(void);

/// Última leitura do observador: um `KageStealthShareState`.
int32_t kage_stealth_share_state(void);

#ifdef __cplusplus
}
#endif
