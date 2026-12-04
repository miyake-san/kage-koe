# ADR-0003: Certificado Local Self-Signed no Keychain do macOS para TCC Permanente

- **Status:** Aceito
- **Data:** 2026-12-04

## Contexto
Como o `kage-koe` é de uso exclusivamente pessoal nas máquinas do autor (com permissão de admin liberada para instalação/configuração), assinar builds locais com ad-hoc (`--sign -`) mudaria o hash do binário a cada compilação, invalidando silenciosamente as permissões TCC do macOS (Microfone, System Audio Process Tap, EventKit, Accessibility).

## Decisão
1. Utilizar um certificado *self-signed* persistente de Code Signing (`KageKoe Local Dev`) importado no Keychain local e marcado como **Always Trust** para *Code Signing* (`scripts/setup-macos-codesign.sh`).
2. Instalar em `/Applications/KageKoe.app` via `scripts/install-macos.sh` (com remoção de quarantine quando aplicável), mantendo ainda o suporte opcional a execução portátil via `portable.mode` ou `KAGE_KOE_DATA_DIR`.

## Consequências
- Permissões TCC persistem entre recompilações a custo \$0 (sem necessidade de conta paga Apple Developer para uso pessoal).
- Caso um dia o projeto passe a ser distribuído a terceiros, bastará trocar `signingIdentity` no `tauri.conf.json` para Developer ID + Notarization.
