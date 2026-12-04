# Prompt RFC 06 — Build, Setup Local com Admin (Certificado Self-Signed / TCC), Portátil e Segurança

Você é um Engenheiro de Release, Segurança Desktop e DevOps especialista em Tauri v2, macOS Code Signing/TCC, Windows e Linux.
Contexto arquitetural fixado (`kage-koe`):
- Aplicativo pessoal em Rust + Tauri v2 (prioridade macOS) para uso exclusivo nas próprias máquinas do usuário.
- Instalação com privilégios de admin permitida para setup limpo e estável, mantendo suporte opcional a modo portátil (execução direta do compilado sem instalar).
- Estrutura modular com binário CLI headless do Core (`kage-core`) + app GUI stealth Tauri (`KageKoe.app`).

Crie uma Especificação Técnica (RFC) ultra-densa para build, instalação, portabilidade e segurança cobrindo:
1. Automação completa de assinatura local no **macOS** com certificado *Self-Signed* persistente no Keychain (`scripts/setup-macos-codesign.sh` + `codesign --force --deep --options runtime`) garantindo **zero perda de permissões TCC** (Microfone, Process Tap, EventKit, Accessibility) entre recompilações, sem conta paga Apple Developer.
2. Script de instalação idempotente com admin (`/Applications/KageKoe.app`, remoção de quarantine, registro opcional de `LaunchAgent` e link simbólico da CLI em `/usr/local/bin`) + configuração completa de `tauri.conf.json`, `Info.plist` (`LSUIElement=true`) e `entitlements.plist`.
3. Design do Modo Portátil opcional (detecção via `KAGE_KOE_DATA_DIR` / `portable.mode` / `./data`) + empacotamento equivalente para Windows (NSIS + `.zip` portátil) e Linux (`AppImage` + tarball).
4. Segurança local de dados sensíveis: criptografia opcional em repouso (SQLCipher / `age` para gravações e transcrições confidenciais) e cofre seguro de API keys.
5. Pipeline de build reprodutível (`justfile` local + GitHub Actions opcional) compilando Rust + ponte Swift + frontend em um único comando.
