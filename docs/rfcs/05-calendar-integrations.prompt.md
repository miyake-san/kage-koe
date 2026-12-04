# Prompt RFC 05 — Integração de Calendários (EventKit, Google, Outlook, iCloud, iCal)

Você é um Engenheiro de Integrações especialista em APIs de calendário, OAuth2 para apps desktop nativos e ecossistema Apple EventKit.
Contexto arquitetural fixado (`kage-koe`):
- Aplicativo pessoal multiplataforma em Rust + Tauri v2 (prioridade macOS), local-first.
- `kage-mod-calendar` é um módulo totalmente desacoplado do Core: ele lê agendas, detecta reuniões e envia comandos/metadados (título, pauta, participantes) para o Core via `kage-core-bus`, sem que o Core dependa de calendários para funcionar.

Crie uma Especificação Técnica (RFC) ultra-densa para `kage-mod-calendar` cobrindo:
1. Trait unificada `CalendarProvider` e modelo normalizado de eventos (expansão de recorrências `RRULE`, fusos IANA, participantes/organizadores e detecção de URLs de reunião Zoom/Meet/Teams/Webex).
2. Implementação por provedor:
   - macOS nativo via **EventKit** (`native/macos-bridge`) como integrador universal rápido para contas iCloud/Google/Outlook já conectadas no macOS.
   - **Google Calendar API v3** via OAuth 2.0 PKCE loopback `127.0.0.1` + `syncToken`.
   - **Microsoft Outlook / Graph API** via OAuth 2.0 PKCE + Delta Queries.
   - **iCloud CalDAV** (`caldav.icloud.com` + App-Specific Password) para Windows/Linux.
   - **iCal (`.ics` / `webcal://`)** remoto (com `ETag`) e local.
3. Armazenamento seguro de tokens/credenciais (macOS Keychain, Windows Credential Manager, Linux Secret Service via `keyring`).
4. Motor de automação: disparo de gravação (notificação discreta ou auto-start), injeção dos nomes dos participantes no glossário do `kage-core-stt` e na diarização, e auto-stop inteligente ao encerrar áudio da chamada.
