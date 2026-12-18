# RFC 06 — Build Reprodutível, Assinatura Local (Self-Signed / TCC), Instalação, Modo Portátil e Segurança

> [!IMPORTANT]
> **Precedência (2026-12-06):** em qualquer divergência, prevalecem a [RFC 07 — Master Blueprint](07-master-blueprint.md) (decisões §1.2, §6.1, §6.1.2 e desvios §6.1.1) e os ADRs [0004](../adrs/0004-cli-split-and-swiftpm-partitioning.md)–[0008](../adrs/0008-hybrid-calendar-integration.md). Os achados desta RFC e a errata pendente estão em [`validation-and-improvements.md`](validation-and-improvements.md). Já corrigido: `effective_exe_dir` resolve `X.app/Contents/MacOS` para a pasta do bundle (o modo portátil do `.app` funciona), com probe real de escrita, e o triple Rust do `justfile` abaixo é `aarch64-apple-darwin`. Não substitua `scripts/verify-boundaries.sh` pelo snippet desta RFC, que é menos rígido.

- **Status:** Draft
- **Data:** 2026-12-04
- **Crates / Componentes:** `scripts/setup-macos-codesign.sh`, `scripts/install-macos.sh`, `justfile`, `native/macos-bridge`, `apps/desktop/src-tauri`, `crates/core/kage-core-storage`, `crates/core/kage-core-cli`, `crates/core/kage-core-bus`, `crates/modules/kage-mod-scheduler`, `crates/modules/kage-mod-calendar`, `.gitignore`, `.github/workflows/ci-release.yml` (proposto)
- **ADRs Relacionados:** [ADR-0001](../adrs/0001-rust-tauri-hexagonal-core.md), [ADR-0002](../adrs/0002-macos-core-audio-tap-and-stealth.md), [ADR-0003](../adrs/0003-self-signed-local-codesign-tcc.md)
- **Documento Mestre:** [Relatório Mestre de Arquitetura (Seção 8)](../architecture/00-master-architecture-report.md#8-instalação-local-com-admin-máquinas-próprias-tcc-permanente-e-modo-portátil-opcional)
- **Especificação de Origem:** [`06-build-packaging-security.prompt.md`](06-build-packaging-security.prompt.md)

---

## 1. Contexto, Decisões a Tomar e Drivers Arquiteturais

### 1.1 Estado Atual do Repositório e Lacunas Identificadas

O repositório `kage-koe` (影声) já estabelece a fundação estrutural do workspace Cargo (`Cargo.toml`), a shell Tauri v2 inicial (`apps/desktop/src-tauri/`), os esqueletos de `scripts/setup-macos-codesign.sh`, `scripts/install-macos.sh`, `justfile`, `native/macos-bridge/Package.swift` e a resolução inicial de diretórios em `crates/core/kage-core-storage/src/lib.rs`. A inspeção desses artefatos revela lacunas concretas que esta RFC resolve antes da implementação de produção:

1. **Assinatura e TCC no macOS (`scripts/setup-macos-codesign.sh`):** O script atual importa o certificado `KageKoe Local Dev` apenas com `-T /usr/bin/codesign`, sem configurar `set-key-partition-list` (causando prompts bloqueantes em builds não interativos), sem detectar certificados homônimos duplicados no Keychain (que quebram `codesign` por ambiguidade) e sem assinar binários CLI headless (`kage-core`, `kage`) com `Info.plist` embarcado e Designated Requirement estável.
2. **Instalação e Fronteira Hexagonal (`scripts/install-macos.sh` e `kage-core-cli`):** O script atual copia `KageKoe.app` via `sudo rm -rf` + `cp -R` sem parar instâncias ativas nem gerenciar o swap atômico, não cria symlinks em `/usr/local/bin/`, não instala o `LaunchAgent` user-level e usa `codesign --deep` sem especificar `--entitlements` nem `--timestamp=none`. Além disso, `crates/core/kage-core-cli/src/main.rs` lista `"run-scheduled-exports"` entre os comandos planejados do `kage-core`, mas `AGENTS.md` §2 proíbe o Anel Interno de depender de `kage-mod-scheduler` ou `kage-mod-converter` — exigindo separação clara entre `kage-core` (Anel Interno) e `kage` (binário/subcomando do Anel Externo).
3. **Configuração Tauri v2 e Ponte SwiftPM:** `apps/desktop/src-tauri` está atualmente em `[workspace].exclude` no `Cargo.toml` raiz; `tauri.conf.json` não define `media-src` nem `connect-src` na CSP para players de áudio e sidecar local (`127.0.0.1`), nem `bundle.externalBin` ou `macOS.hardenedRuntime`; `Info.plist` omite `NSSupportsSuddenTermination = false` e `NSSupportsAutomaticTermination = false` (risco de perda de áudio/WAL em shutdown do SO); e `native/macos-bridge/Package.swift` expõe apenas um alvo monolítico (`KageMacBridge`) em vez de targets alinhados às fronteiras Core vs. Módulos.
4. **Portabilidade vs. Diretórios de SO e Empacotamento Cross-OS:** `WorkspacePaths::resolve` já implementa `KAGE_KOE_DATA_DIR` e `portable.mode`, mas ainda não separa diretórios de dados legíveis (`~/Meetings/`) dos diretórios de configuração, logs e runtimes pesados do SO (`~/Library/Application Support/dev.miyake.kagekoe/`, `%LOCALAPPDATA%\KageKoe\`, `~/.config/kage-koe/`), nem trata a detecção de `./data` ou `APPIMAGE` no Linux.
5. **Segurança Local de Dados e Segredos:** Não existe contrato para criptografia opcional em repouso (SQLCipher + streaming `age`), abstração de cofre de API keys (`SecretVault` via OS keyring ou cofre portátil cifrado), nem hooks de bloqueio de vazamento no Git além das regras iniciais do `.gitignore`.

### 1.2 Invariantes e Drivers de Decisão

Toda decisão desta RFC é subordinada às seguintes restrições travadas em [`AGENTS.md`](../../AGENTS.md) e nos ADRs:

- **Fronteira Hexagonal Inviolável (`AGENTS.md` §2, `ADR-0001`):** Nenhuma crate em `crates/core/*` (`kage-core-*`) pode depender de `crates/modules/*`, `tauri`, UI, `typst`, `docx-rs`, `EventKit` ou `mod-voice-studio`. O comando `just test-core` (`cargo test -p kage-core-*`) deve compilar e passar isoladamente em qualquer plataforma.
- **Escopo Pessoal com Admin Permitido (`AGENTS.md` §1, `ADR-0003`):** Uso exclusivo nas próprias máquinas do autor (macOS 14.2+ Apple Silicon como prioridade #1; Windows 10/11 e Linux como secundários), com custo **$0** de licenciamento/assinatura Apple, tolerando instalação com `sudo`/admin para setup inicial estável e mantendo modo portátil *zero-install* opcional.
- **Stealth Máximo e Zero-Bot (`AGENTS.md` §3, `ADR-0002`):** Manter `LSUIElement = true`, `ActivationPolicy::Accessory`, `set_content_protected(true)` (`sharingType = .none` + `NSPanel` no macOS; `WDA_EXCLUDEFROMCAPTURE` no Windows), captura via `AudioHardwareCreateProcessTap` (`NSAudioCaptureUsageDescription`) sem `ScreenCaptureKit`, e operação headless padrão.
- **Persistência Anti-Perda e Isolamento de Memória (`AGENTS.md` §3):** Áudio bruto persistido incrementalmente em disco antes de qualquer chamada STT/API; workers/sidecars ML executados como processos filhos encerráveis (evitando também acoplamento de validação de bibliotecas dinâmicas no processo Tauri).
- **Segurança de Repositório:** Todo script shell usa `set -euo pipefail` e é idempotente; nunca commitar `.key`, `.crt`, `.p12`, `.pem`, `.agekey`, bancos `.sqlite`, gravações ou pesos de modelos.

---

## 2. Comparação de Alternativas e Trade-offs

### 2.1 Eixo A — Assinatura de Código e Estabilidade TCC no macOS

| Dimensão | Status Quo: Ad-Hoc (`codesign --sign -`) | Alternativa 1 (Escolhida): Self-Signed Local Persistente (`KageKoe Local Dev`) | Alternativa 2: Apple Developer ID + Notarization (`$99/ano`) |
| :--- | :--- | :--- | :--- |
| **Designated Requirement (`csreq`)** | Amarrado ao `cdhash` do binário a cada build (`cdhash H"..."`). | Amarrado ao `identifier` + hash raiz do certificado persistente (`certificate root H"..."`). | Amarrado ao `identifier` + `Team ID` + cadeia `Developer ID Application`. |
| **Atrito TCC entre Recompilações** | **Crítico.** Cada `cargo build` invalida Microfone, Process Tap, EventKit e Accessibility; Process Tap falha silenciosamente enviando zeros. | **Zero.** Recompilar 100+ vezes preserva todas as permissões TCC sem re-autorização. | **Zero.** Preserva TCC em todas as máquinas e sobrevive ao Gatekeeper sem `xattr`. |
| **Custo Financeiro** | $0. | **$0.** | $99 USD/ano + conta Apple Developer ativa. |
| **Gatekeeper / `com.apple.quarantine`** | Bloqueado em transferências entre máquinas se houver quarentena. | Exige confiança local no Keychain (`trustRoot` para `codeSign`) e remoção de `com.apple.quarantine` na instalação local. | Aprovado nativamente pelo Gatekeeper em qualquer Mac de terceiros. |
| **Hardened Runtime (`--options runtime`)** | Suportado, mas sem identidade estável. | **Suportado totalmente** com `entitlements.plist` e assinatura *inside-out*. | Suportado com timestamp server Apple obrigatório (`--timestamp`). |
| **Operação / Onboarding** | Nenhum setup prévio. | Execução única por máquina de `./scripts/setup-macos-codesign.sh` (requer admin). | Requer geração de CSR no Xcode/Portal, gestão de segredo `.p12` e API key do `notarytool`. |
| **Migração Futura** | Re-assinatura total e reset único de TCC. | **Trivial:** trocar `signingIdentity` em `tauri.conf.json` e variável `KAGE_KOE_CERT_NAME`; reset único de TCC na transição para o novo certificado. | Já é o destino de distribuição pública. |
| **Rollback / Teardown** | N/A. | Remover certificado do `login.keychain-db` e `System.keychain` + `tccutil reset All dev.miyake.kagekoe`. | Revogar certificado no portal Apple. |

**Decisão (Eixo A):** Adota-se a **Alternativa 1 (`KageKoe Local Dev` Self-Signed Persistente)**, implementando [`ADR-0003`](../adrs/0003-self-signed-local-codesign-tcc.md) com assinatura *inside-out*, `set-key-partition-list` e cobertura explícita também para o binário headless CLI dentro do bundle.

### 2.2 Eixo B — Empacotamento, Instalação e Portabilidade

| Dimensão | Status Quo Ingênuo: Instalado Exclusivo | Alternativa 1: Portátil Exclusivo (`./data` apenas) | Alternativa 2 (Escolhida): Dual-Mode Determinístico (`Instalado + Portátil Opcional`) |
| :--- | :--- | :--- | :--- |
| **Arquitetura de Caminhos** | Caminhos fixos (`~/Library`, `/Applications`, `%LOCALAPPDATA%`). | Tudo relativo ao executável (`./data`). | `WorkspacePaths::resolve` com precedência determinística + separação `WorkspacePaths` vs `AppRuntimeDirs`. |
| **Experiência no macOS** | Excelente para daemon/LaunchAgent e TCC. | Frágil para `LaunchAgent` e Accessibility se o binário muda de pasta (ex.: SSD desmontado). | `/Applications/KageKoe.app` + `LaunchAgent` estável no uso diário **e** execução direta de SSD/tarball com `portable.mode` ou `KAGE_KOE_DATA_DIR`. |
| **Zero-Footprint / Testes** | Deixa estado no sistema operacional ao testar builds experimentais. | Zero rastros no SO anfitrião. | **Zero rastros no modo portátil** (config, logs, cache, cofre e runtimes encapsulados em `<root>/_system/`). |
| **Performance e Concorrência** | SQLite WAL em APFS/NTFS local de alta velocidade. | Risco se usuário rodar de volume exFAT/FAT32 (sem symlinks/xattrs/locking robusto). | Padrão instalado em disco local; modo portátil com guardrail alertando sobre filesystems sem suporte a locks/xattrs (exFAT). |
| **Teardown / Desinstalação** | Requer remover `.app`, `LaunchAgent`, `~/Library/Application Support` e `/usr/local/bin`. | Basta apagar a pasta. | Script `--uninstall` remove artefatos instalados preservando `~/Meetings/` por segurança; modo portátil é apagado removendo o diretório. |

**Decisão (Eixo B):** Adota-se a **Alternativa 2 (Dual-Mode Determinístico)** estendendo `WorkspacePaths` com `AppRuntimeDirs` para isolar dados humanos legíveis de estado interno do sistema.

### 2.3 Eixo C — Segurança em Repouso e Cofre de Segredos

| Dimensão | Status Quo: Plaintext + `.env`/TOML | Alternativa 1: Criptografia Obrigatória Total em Disco | Alternativa 2 (Escolhida): Opt-In Híbrido (OS Keyring/Cofre `age` + SQLCipher e `age` Streaming Opcionais) |
| :--- | :--- | :--- | :--- |
| **Compatibilidade Obsidian / Finder** | 100% transparente. | Quebra leitura direta de `.md`/`.txt`/`.opus` pelo Obsidian/Finder sem descriptografia. | **100% compatível por padrão** (confiando em FileVault/BitLocker/LUKS), permitindo marcar sessões ou workspace inteiro como confidencial (`.age` + SQLCipher). |
| **Proteção de API Keys** | Crítico: chaves em texto claro sujeitas a commit acidental. | Segura, mas exige digitar senha mestra a cada boot. | **Zero API keys em TOML/disco claro:** `SecretVault` usa `keyring` nativo no modo instalado e cofre `secrets.vault.age` (Argon2id/scrypt) no modo portátil. |
| **Custo de Performance (Áudio 2h)** | Zero overhead. | Overhead contínuo de cifragem para todas as reuniões. | Cifragem streaming `age` em chunks de 64 KiB (< 1% CPU no Apple Silicon) com chave pública X25519 apenas quando habilitada. |
| **Migração / Rollback** | Sem caminho seguro de endurecimento. | Irreversível sem ferramenta de exportação. | Migração atômica reversível (`encrypt-workspace` / `decrypt-workspace` via CLI) e rotação de chaves no `SecretVault`. |

### 2.4 Visão Geral da Arquitetura de Build, Empacotamento e Segurança

```mermaid
flowchart TD
    subgraph BuildPipe ["Pipeline Reprodutível (justfile / CI)"]
        S1["SwiftPM Multi-Target (KageMacAudio, KageMacSpeech, KageMacStealth, KageMacCalendar)"]
        R1["Anel Interno Core (crates/core/*) + Gate: just test-core"]
        R2["Anel Externo Módulos (crates/modules/*)"]
        UI["Frontend WebView (apps/desktop/ui/dist)"]
        Tauri["Tauri v2 Shell (apps/desktop/src-tauri)"]
        S1 --> R1
        S1 --> R2
        R1 --> R2
        R1 --> Tauri
        R2 --> Tauri
        UI --> Tauri
    end

    subgraph SignMac ["Assinatura Persistente macOS (ADR-0003)"]
        Cert["Keychain: KageKoe Local Dev (Self-Signed 10a + TrustRoot)"]
        InsideOut["Assinatura Inside-Out (kage-core -> kage -> Frameworks -> KageKoe.app)"]
        TCC["TCC Permanente (Mic, AudioCapture, Speech, Calendar, Accessibility)"]
        Cert --> InsideOut --> TCC
    end

    subgraph RuntimeMode ["Dual-Mode e Segurança Local"]
        Res{"Resolução: KAGE_KOE_DATA_DIR > portable.mode > Instalado"}
        Inst["Instalado (/Applications/KageKoe.app + ~/Meetings + ~/Library + OS Keyring)"]
        Port["Portátil (<root>/data + <root>/_system/{config,logs,secrets.vault.age})"]
        Crypto["Camada Opt-In: SQLCipher (index.sqlite) + age Streaming (.opus.age / .md.age)"]
        Res -- "Padrão" --> Inst --> Crypto
        Res -- "Env / Marcador" --> Port --> Crypto
    end

    Tauri --> InsideOut
    InsideOut --> Res
```

---

## 3. Item 1 — Assinatura Local Persistente no macOS e Garantia de Zero Perda TCC

### 3.1 Anatomia do `tccd`, `csreq` e Designated Requirement

No macOS, o daemon `tccd` autoriza acesso a recursos sensíveis vinculando a entrada do banco de permissões (`TCC.db`) ao **Code Signing Requirement (`csreq`)** calculado a partir do **Designated Requirement (DR)** do executável:

- **Falha do Ad-Hoc (`--sign -`):** Sem identidade criptográfica assinada, o `codesign` sintetiza um DR baseado exclusivamente no `cdhash` (hash criptográfico do diretório de código do Mach-O):
  ```text
  designated => cdhash H"9f3a8c..."
  ```
  Qualquer recompilação de Rust, Swift ou empacotamento de assets altera o `cdhash`. O macOS **não** reexibe o diálogo de permissão automaticamente na maioria dos serviços; em vez disso, o `AudioHardwareCreateProcessTap` continua sendo criado na API HAL, mas entrega buffers PCM preenchidos com `0.0` (silêncio absoluto), enquanto `EKEventStore` e `AXIsProcessTrusted` retornam negado.
- **Solução com Certificado Self-Signed Persistente (`KageKoe Local Dev`):** Ao assinar com um certificado X.509 de Code Signing cuja chave privada reside no `login.keychain-db` e cuja raiz está marcada como confiável (`trustRoot` para política `codeSign`), o `codesign` gera um DR estável baseado em identificador do bundle e âncora do certificado:
  ```text
  designated => identifier "dev.miyake.kagekoe" and certificate root H"<sha256_do_certificado_local>"
  ```
  Alternativamente, caso o mesmo certificado assine o binário CLI (`dev.miyake.kagekoe.core` e `dev.miyake.kagekoe.cli`), cada binário preserva um `identifier` distinto combinado ao mesmo `certificate root H"<sha256>"`. Como o par de chaves do certificado tem validade de 10 anos (`3650` dias) e nunca é regenerado se já existir no Keychain, o DR permanece **bit-a-bit idêntico** entre centenas de recompilações locais, atualizações de dependências Rust e upgrades de versão do app.

### 3.2 Matriz Completa de Permissões TCC do KageKoe

| Serviço TCC | Chave `Info.plist` | Entitlement (`entitlements.plist`) | Consumidor Real | Comportamento em Quebra TCC |
| :--- | :--- | :--- | :--- | :--- |
| **Microfone** (`kTCCServiceMicrophone`) | `NSMicrophoneUsageDescription` | `com.apple.security.device.audio-input` | `kage-core-audio` (`AVAudioEngine` / `cpal`) | Captura falha ou retorna silêncio; usado em Reunião e `mod-dictation`. |
| **System Audio Tap** (`kTCCServiceAudioCapture`) | `NSAudioCaptureUsageDescription` | *(Sem entitlement restrito; gate via `Info.plist` + TCC)* | `kage-core-audio` (`KageMacAudio` via `AudioHardwareCreateProcessTap`) | **Falha silenciosa:** entrega `0.0` constante. Mitigado por `is_absolute_silence` + `silence_tcc_watchdog_ms: 2_000`. |
| **Speech Recognition** (`kTCCServiceSpeechRecognition`) | `NSSpeechRecognitionUsageDescription` | *(Não exige entitlement fora de App Sandbox)* | `kage-core-stt` (`KageMacSpeech`: `SpeechAnalyzer` / `SFSpeechRecognizer`) | Erro `SFSpeechRecognizerAuthorizationStatus.denied`; `kage-core-router` faz failover para `whisper_local`. |
| **Calendário / EventKit** (`kTCCServiceCalendar`) | `NSCalendarsFullAccessUsageDescription` *(+ fallback `NSCalendarsUsageDescription`)* | `com.apple.security.personal-information.calendars` | `kage-mod-calendar` (`KageMacCalendar`: `EKEventStore`) | `requestFullAccessToEvents` retorna `false`; eventos de calendário ficam indisponíveis sem afetar o Core. |
| **Accessibility** (`kTCCServiceAccessibility`) | *(Sem chave dedicada; gerenciado em System Settings → Privacy → Accessibility)* | *(Não há entitlement público; requer assinatura estável + path estável)* | `kage-mod-dictation` (paste via `CGEventPost` / monitoração global) | `AXIsProcessTrusted()` retorna `false`; ditado funciona gravando/copiando para clipboard, mas não cola automaticamente. |

> [!WARNING]
> **Atenção sobre `kTCCServiceAudioCapture` vs `ScreenCapture`:** No macOS 14.2+, o Core Audio Process Tap usa exclusivamente a permissão `System Audio Recording Only` (`NSAudioCaptureUsageDescription`), **nunca** exigindo `Screen Recording` (`kTCCServiceScreenCapture`). Mantenha qualquer API `SCStream` fora do binário para evitar que o macOS acione a pílula de gravação de tela na barra de menu.

### 3.3 Especificação Endurecida de `scripts/setup-macos-codesign.sh`

O script atual em [`scripts/setup-macos-codesign.sh`](../../scripts/setup-macos-codesign.sh) deve ser endurecido para resolver quatro problemas operacionais críticos no macOS 14–26:
1. **Compatibilidade OpenSSL 3.x + macOS `security import`:** A flag `-legacy` no `openssl pkcs12 -export` é obrigatória quando o Homebrew/OpenSSL 3.x está no `PATH`, pois o `security import` do macOS rejeita cifras PBES2/AES-256 padrão do PKCS#12 v3 com `MAC verification failed` ou `Unknown format`.
2. **Prevenção de Certificados Duplicados:** Se `KageKoe Local Dev` já existir com `trustRoot` válido, não reimportar (um segundo certificado com mesmo `CN` faz o comando `codesign --sign "KageKoe Local Dev"` abortar com erro `ambiguous`). Se houver mais de 1 identidade correspondente, o script deve abortar orientando limpeza explícita.
3. **Keychain ACL (`set-key-partition-list`) sem Trava Interativa:** Além de `-T /usr/bin/codesign`, deve-se permitir acesso de partição de chaves para ferramentas Apple (`apple-tool:`, `apple:`, `codesign:`) via `security set-key-partition-list` (com prompt controlado ou `KAGE_KOE_KEYCHAIN_PASS` opcional somente em memória, nunca salvo em arquivo), evitando travamentos de `codesign` em sessões SSH/CI locais/Tauri bundler.
4. **Extensões X.509 Explícitas para `security find-identity -p codesigning`:** Configurar arquivo `openssl.cnf` temporário dentro de `TMP_DIR` com `umask 077`, garantindo `basicConstraints = critical, CA:false`, `keyUsage = critical, digitalSignature`, `extendedKeyUsage = critical, codeSigning` e `subjectKeyIdentifier = hash`.

Especificação completa do script endurecido (idempotente e conforme `AGENTS.md` §3):

```bash
#!/usr/bin/env bash
set -euo pipefail

# Provisiona (de forma idempotente) um certificado self-signed persistente de Code Signing
# no Keychain do macOS para manter permissões TCC entre recompilações locais ($0).

CERT_NAME="${KAGE_KOE_CERT_NAME:-KageKoe Local Dev}"
LOGIN_KEYCHAIN="${HOME}/Library/Keychains/login.keychain-db"
SYSTEM_KEYCHAIN="/Library/Keychains/System.keychain"

for cmd in openssl security codesign awk grep; do
  command -v "${cmd}" >/dev/null 2>&1 || {
    echo "[erro] Ferramenta obrigatória ausente no PATH: ${cmd}" >&2
    exit 1
  }
done

if [[ "$(uname -s)" != "Darwin" ]]; then
  echo "[erro] Este script aplica-se exclusivamente ao macOS." >&2
  exit 1
fi

# Verifica duplicidade ou existência prévia no Keychain de login
MATCH_COUNT="$(security find-identity -v -p codesigning "${LOGIN_KEYCHAIN}" 2>/dev/null \
  | grep -c "\"${CERT_NAME}\"" || true)"

if [[ "${MATCH_COUNT}" -gt 1 ]]; then
  echo "[erro] Encontradas ${MATCH_COUNT} identidades com CN '${CERT_NAME}' em ${LOGIN_KEYCHAIN}." >&2
  echo "       Remova duplicatas no Acesso às Chaves (Keychain Access) para evitar ambiguidade no codesign." >&2
  exit 1
fi

if [[ "${MATCH_COUNT}" -eq 1 ]]; then
  echo "[ok] Identidade de Code Signing '${CERT_NAME}' já está pronta e válida em ${LOGIN_KEYCHAIN}."
  security find-identity -v -p codesigning "${LOGIN_KEYCHAIN}" | grep "\"${CERT_NAME}\""
  exit 0
fi

OLD_UMASK="$(umask)"
umask 077
TMP_DIR="$(mktemp -d)"
cleanup() {
  rm -rf "${TMP_DIR}"
  umask "${OLD_UMASK}"
}
trap cleanup EXIT

cat > "${TMP_DIR}/openssl.cnf" <<EOF
[req]
distinguished_name = req_dn
x509_extensions = codesign_ext
prompt = no

[req_dn]
CN = ${CERT_NAME}
O = KageKoe Personal Local Dev

[codesign_ext]
basicConstraints = critical, CA:false
keyUsage = critical, digitalSignature
extendedKeyUsage = critical, codeSigning
subjectKeyIdentifier = hash
EOF

# Senha efêmera aleatória apenas para transporte PKCS#12 em TMP_DIR
P12_PASS="$(openssl rand -hex 24)"

echo "[1/4] Gerando par de chaves RSA-3072 e certificado self-signed '${CERT_NAME}' (10 anos)..."
openssl req -x509 -newkey rsa:3072 -sha256 -days 3650 -nodes \
  -config "${TMP_DIR}/openssl.cnf" \
  -keyout "${TMP_DIR}/dev.key" \
  -out "${TMP_DIR}/dev.crt" 2>/dev/null

echo "[2/4] Empacotando em PKCS#12 legado compatível com macOS Security.framework..."
openssl pkcs12 -export -legacy \
  -in "${TMP_DIR}/dev.crt" \
  -inkey "${TMP_DIR}/dev.key" \
  -out "${TMP_DIR}/dev.p12" \
  -name "${CERT_NAME}" \
  -password "pass:${P12_PASS}"

echo "[3/4] Importando chave privada e certificado em ${LOGIN_KEYCHAIN}..."
security import "${TMP_DIR}/dev.p12" \
  -k "${LOGIN_KEYCHAIN}" \
  -P "${P12_PASS}" \
  -T /usr/bin/codesign \
  -T /usr/bin/security

# Libera a partição ACL para codesign evitar prompts bloqueantes em builds automatizados
if [[ -n "${KAGE_KOE_KEYCHAIN_PASS:-}" ]]; then
  security set-key-partition-list -S "apple-tool:,apple:,codesign:" -s -k "${KAGE_KOE_KEYCHAIN_PASS}" "${LOGIN_KEYCHAIN}" >/dev/null
else
  echo "[info] Aplicando ACL de partição no Keychain de login (pode solicitar a senha do seu usuário macOS)..."
  security set-key-partition-list -S "apple-tool:,apple:,codesign:" -s "${LOGIN_KEYCHAIN}" || true
fi

echo "[4/4] Aplicando confiança trustRoot para política codeSign em ${SYSTEM_KEYCHAIN} (requer admin)..."
sudo security add-trusted-cert -d -r trustRoot -p codeSign -k "${SYSTEM_KEYCHAIN}" "${TMP_DIR}/dev.crt"

# Valida resultado final
FINAL_IDENTITY="$(security find-identity -v -p codesigning "${LOGIN_KEYCHAIN}" | grep "\"${CERT_NAME}\"" || true)"
if [[ -z "${FINAL_IDENTITY}" ]]; then
  echo "[erro] Certificado importado, mas ainda não aparece como válido em find-identity." >&2
  echo "       Verifique no Acesso às Chaves se 'Assinatura de Código' está como 'Confiar Sempre'." >&2
  exit 1
fi

echo "[ok] Certificado configurado com sucesso:"
echo "     ${FINAL_IDENTITY}"
```

### 3.4 Assinatura *Inside-Out* e Identidade para CLIs Headless (`kage-core` / `kage`)

Um ponto frequentemente negligenciado em apps Tauri + CLI é que `codesign --deep` é considerado *deprecated* pela Apple em cenários com múltiplos executáveis ou dylibs (como `libonnxruntime.dylib`, `kage-core` ou `kage` dentro de `Contents/MacOS/`), pois aplica os mesmos entitlements a tudo ou falha em validar subcomponentes com Hardened Runtime.

**Regra de Assinatura *Inside-Out*:**
1. **Dylibs e Frameworks** (`Contents/Frameworks/*.dylib`, `Contents/Frameworks/*.framework`): assinados primeiro **sem** entitlements de app (`--force --options runtime --timestamp=none`).
2. **Binários Auxiliares e CLIs no Bundle** (`Contents/MacOS/kage-core`, `Contents/MacOS/kage`):
   - Devem embutir um `Info.plist` mínimo no segmento Mach-O (`__TEXT,__info_plist`) durante a linkagem do Cargo/Rust (via `build.rs` para `target_os = "macos"` com `println!("cargo:rustc-link-arg=-sectcreate"); println!("cargo:rustc-link-arg=__TEXT"); println!("cargo:rustc-link-arg=__info_plist");`) contendo `CFBundleIdentifier` (`dev.miyake.kagekoe.core` / `dev.miyake.kagekoe.cli`) e as strings `NSMicrophoneUsageDescription` / `NSAudioCaptureUsageDescription` / `NSSpeechRecognitionUsageDescription`! Sem `Info.plist` embarcado no Mach-O de linha de comando, o macOS 14+ **aborta imediatamente com `SIGABRT` (TCC crash)** quando o executável CLI solicita acesso a microfone ou Process Tap fora do `.app` principal!
   - Assinados com `codesign --force --options runtime --entitlements <cli-entitlements.plist> --timestamp=none --sign "${CERT_NAME}"`.
3. **Bundle Principal (`KageKoe.app`)**: assinado por último (`--force` **sem** `--deep` no pipeline final, usando `--entitlements entitlements.plist --options runtime --timestamp=none`).

### 3.5 Runbook de Diagnóstico TCC, Gatekeeper e Logs

Sempre que houver suspeita de permissão silenciosa ou falha ao carregar o app após compilação, execute o runbook em ordem:

```bash
# 1. Verificar se existe exatamente 1 identidade válida no Keychain
security find-identity -v -p codesigning

# 2. Inspecionar autoridade e Designated Requirement (DR) do bundle instalado
# Esperado: Authority=KageKoe Local Dev | designated => identifier "dev.miyake.kagekoe" and certificate root H"..."
# Se aparecer "cdhash H...", o binário caiu em assinatura ad-hoc e perderá TCC no próximo build!
codesign -dv --verbose=4 /Applications/KageKoe.app 2>&1 | grep -E "Identifier|Authority|Runtime|Signature"
codesign -d -r- /Applications/KageKoe.app

# 3. Verificar integridade estrita da assinatura e entitlements aplicados
codesign --verify --deep --strict --verbose=2 /Applications/KageKoe.app
codesign -d --entitlements :- /Applications/KageKoe.app

# 4. Verificar atributos de quarentena (não deve retornar com.apple.quarantine)
xattr -lr /Applications/KageKoe.app | grep -i quarantine || echo "Sem quarantine"

# 5. Avaliar Gatekeeper (Nota esperada: para self-signed, spctl reporta rejected/Unnotarized Developer ID;
# isso é NORMAL para distribuição local não-notarizada e NÃO impede execução após remoção de quarantine)
spctl --assess --type execute --verbose=4 /Applications/KageKoe.app || true

# 6. Consultar logs em tempo real do tccd e KageKoe para diagnosticar bloqueios silenciosos
log show --predicate 'subsystem == "com.apple.TCC" OR process == "KageKoe" OR process == "kage-core"' --last 10m --info --debug

# 7. Reset seletivo de TCC (apenas se o banco TCC corrompeu após transição de assinatura antiga)
tccutil reset Microphone dev.miyake.kagekoe
tccutil reset AudioCapture dev.miyake.kagekoe
tccutil reset SpeechRecognition dev.miyake.kagekoe
tccutil reset Calendar dev.miyake.kagekoe
tccutil reset Accessibility dev.miyake.kagekoe
# Em último caso:
# tccutil reset All dev.miyake.kagekoe
```

---

## 4. Item 2 — Instalação Idempotente com Admin e Configuração Tauri v2

### 4.1 Fronteira Hexagonal nas CLIs: `kage-core` (Anel Interno) vs `kage` (Anel Externo)

A inspeção de [`crates/core/kage-core-cli/src/main.rs`](../../crates/core/kage-core-cli/src/main.rs) mostrou que o placeholder atual lista `"Comandos planejados: record | transcribe | sessions | run-scheduled-exports"`. Para preservar rigorosamente a regra inviolável de [`AGENTS.md`](../../AGENTS.md) §2 (nenhuma crate `kage-core-*` pode depender de `kage-mod-scheduler`, `kage-mod-converter`, `kage-mod-summarizer` ou `kage-mod-calendar`), a arquitetura de linha de comando é dividida em **dois binários complementares** empacotados dentro do bundle e expostos em `/usr/local/bin/`:

| Binário CLI | Anel / Crate | Responsabilidades Permitidas | Invocador Principal |
| :--- | :--- | :--- | :--- |
| **`kage-core`** | **Anel Interno** (`crates/core/kage-core-cli`) | `record`, `transcribe`, `sessions` (listar/buscar FTS5), `status`, `paths`. Consome **somente** `kage-core-*`. | Uso headless puro, scripts de captura, testes isolados do Core. |
| **`kage`** *(proposto)* | **Anel Externo** (`crates/apps/kage-cli` ou subcomando CLI dedicado de módulo orquestrador fora de `crates/core/*`) | `run-scheduled-exports` (`kage-mod-scheduler` + `kage-mod-converter`), `summarize` (`kage-mod-summarizer`), `convert` (MD → PDF/DOCX), `calendar sync`, `vault` (migração SQLCipher/`age`/API keys). | **`LaunchAgent` / Task Scheduler / `systemd --user`** e automações completas do usuário. |

Ambos os binários residem em `/Applications/KageKoe.app/Contents/MacOS/` (compartilhando assinatura local e acesso a frameworks empacotados) e são expostos via symlinks idempotentes em `/usr/local/bin/kage-core` e `/usr/local/bin/kage`.

### 4.2 Especificação Completa e Idempotente de `scripts/install-macos.sh`

```bash
#!/usr/bin/env bash
set -euo pipefail

# Instalação/atualização idempotente do KageKoe no macOS (requer admin para /Applications e /usr/local/bin).
# Suporta parada graciosa, cópia via staging atômico, remoção de quarantine, assinatura inside-out,
# exposição das CLIs e registro opcional do LaunchAgent user-level.

APP_SRC="apps/desktop/src-tauri/target/release/bundle/macos/KageKoe.app"
CORE_CLI_SRC="target/release/kage-core"
FULL_CLI_SRC="target/release/kage"
APP_DST="/Applications/KageKoe.app"
BIN_DIR="/usr/local/bin"
CERT_NAME="${KAGE_KOE_CERT_NAME:-KageKoe Local Dev}"
ENTITLEMENTS_PATH="apps/desktop/src-tauri/entitlements.plist"
CLI_ENTITLEMENTS_PATH="apps/desktop/src-tauri/entitlements-cli.plist"
INSTALL_LAUNCH_AGENT="false"
LAUNCH_AGENT_LABEL="dev.miyake.kagekoe.exporter"

usage() {
  cat <<EOF
Uso: $0 [opções]
  --app <path>              Caminho para KageKoe.app compilado (padrão: ${APP_SRC})
  --core-cli <path>         Caminho para binário kage-core (padrão: ${CORE_CLI_SRC})
  --cli <path>              Caminho para binário kage completo (padrão: ${FULL_CLI_SRC})
  --with-launch-agent       Instala/atualiza LaunchAgent user-level (${LAUNCH_AGENT_LABEL})
  --without-launch-agent    Remove LaunchAgent se presente
  -h, --help                Exibe ajuda
EOF
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --app) APP_SRC="$2"; shift 2 ;;
    --core-cli) CORE_CLI_SRC="$2"; shift 2 ;;
    --cli) FULL_CLI_SRC="$2"; shift 2 ;;
    --with-launch-agent) INSTALL_LAUNCH_AGENT="true"; shift ;;
    --without-launch-agent) INSTALL_LAUNCH_AGENT="remove"; shift ;;
    -h|--help) usage; exit 0 ;;
    *)
      if [[ -d "$1" && "$1" == *.app ]]; then
        APP_SRC="$1"; shift
      else
        echo "[erro] Argumento desconhecido: $1" >&2; usage; exit 1
      fi
      ;;
  esac
done

[[ -d "${APP_SRC}" ]] || { echo "[erro] Bundle não encontrado em ${APP_SRC}" >&2; exit 1; }
[[ -f "${ENTITLEMENTS_PATH}" ]] || { echo "[erro] Entitlements ausente em ${ENTITLEMENTS_PATH}" >&2; exit 1; }

TARGET_USER="${SUDO_USER:-$USER}"
TARGET_UID="$(id -u "${TARGET_USER}")"
TARGET_GID="$(id -g "${TARGET_USER}")"
TARGET_HOME="$(dscl . -read "/Users/${TARGET_USER}" NFSHomeDirectory | awk '{print $2}')"
LOGIN_KEYCHAIN="${TARGET_HOME}/Library/Keychains/login.keychain-db"
PLIST_PATH="${TARGET_HOME}/Library/LaunchAgents/${LAUNCH_AGENT_LABEL}.plist"

run_as_target_user() {
  if [[ "${EUID}" -eq 0 && "${TARGET_USER}" != "root" ]]; then
    sudo -u "${TARGET_USER}" "$@"
  else
    "$@"
  fi
}

# Garante que o certificado local existe no Keychain do usuário antes de prosseguir
if ! run_as_target_user security find-identity -v -p codesigning "${LOGIN_KEYCHAIN}" | grep -q "\"${CERT_NAME}\""; then
  echo "[erro] Certificado '${CERT_NAME}' não encontrado em ${LOGIN_KEYCHAIN}." >&2
  echo "       Execute './scripts/setup-macos-codesign.sh' primeiro." >&2
  exit 1
fi

echo "[1/6] Encerrando instâncias em execução para evitar corrupção de WAL/dylibs..."
run_as_target_user launchctl bootout "gui/${TARGET_UID}/${LAUNCH_AGENT_LABEL}" 2>/dev/null || true
pkill -TERM -x "KageKoe" 2>/dev/null || true
sleep 1
pkill -KILL -x "KageKoe" 2>/dev/null || true

TMP_STAGE="$(run_as_target_user mktemp -d)"
trap 'rm -rf "${TMP_STAGE}"' EXIT
STAGE_APP="${TMP_STAGE}/KageKoe.app"

echo "[2/6] Preparando staging em espaço de usuário..."
run_as_target_user ditto "${APP_SRC}" "${STAGE_APP}"

# Incorpora CLIs no bundle se compiladas, mantendo assinatura unificada
if [[ -x "${CORE_CLI_SRC}" ]]; then
  run_as_target_user cp -f "${CORE_CLI_SRC}" "${STAGE_APP}/Contents/MacOS/kage-core"
  run_as_target_user chmod 755 "${STAGE_APP}/Contents/MacOS/kage-core"
fi
if [[ -x "${FULL_CLI_SRC}" ]]; then
  run_as_target_user cp -f "${FULL_CLI_SRC}" "${STAGE_APP}/Contents/MacOS/kage"
  run_as_target_user chmod 755 "${STAGE_APP}/Contents/MacOS/kage"
fi

echo "[3/6] Removendo com.apple.quarantine..."
run_as_target_user xattr -dr com.apple.quarantine "${STAGE_APP}" 2>/dev/null || true

echo "[4/6] Aplicando assinatura inside-out com '${CERT_NAME}' (Keychain do usuário)..."
# 4a. Bibliotecas dinâmicas e frameworks internos (se presentes)
if [[ -d "${STAGE_APP}/Contents/Frameworks" ]]; then
  while IFS= read -r -d '' fw_item; do
    run_as_target_user codesign --force --options runtime --timestamp=none \
      --keychain "${LOGIN_KEYCHAIN}" --sign "${CERT_NAME}" "${fw_item}"
  done < <(find "${STAGE_APP}/Contents/Frameworks" -maxdepth 2 \( -name "*.dylib" -o -name "*.framework" \) -print0)
fi

# 4b. Executáveis auxiliares dentro de Contents/MacOS (exceto o executável principal)
for bin_name in kage-core kage; do
  if [[ -x "${STAGE_APP}/Contents/MacOS/${bin_name}" ]]; then
    if [[ -f "${CLI_ENTITLEMENTS_PATH}" ]]; then
      run_as_target_user codesign --force --options runtime --timestamp=none \
        --keychain "${LOGIN_KEYCHAIN}" --entitlements "${CLI_ENTITLEMENTS_PATH}" \
        --sign "${CERT_NAME}" "${STAGE_APP}/Contents/MacOS/${bin_name}"
    else
      run_as_target_user codesign --force --options runtime --timestamp=none \
        --keychain "${LOGIN_KEYCHAIN}" --sign "${CERT_NAME}" "${STAGE_APP}/Contents/MacOS/${bin_name}"
    fi
  fi
done

# 4c. Bundle principal
run_as_target_user codesign --force --options runtime --timestamp=none \
  --keychain "${LOGIN_KEYCHAIN}" --entitlements "${ENTITLEMENTS_PATH}" \
  --sign "${CERT_NAME}" "${STAGE_APP}"

# Valida assinatura estrita antes de tocar em /Applications
run_as_target_user codesign --verify --deep --strict --verbose=2 "${STAGE_APP}"

# Swap em /Applications (única etapa que requer privilégio admin)
APP_NEW="/Applications/.KageKoe.app.new.$$"
sudo rm -rf "${APP_NEW}"
sudo ditto "${STAGE_APP}" "${APP_NEW}"
sudo rm -rf "${APP_DST}"
sudo mv "${APP_NEW}" "${APP_DST}"

echo "[5/6] Atualizando symlinks das CLIs em ${BIN_DIR}..."
sudo mkdir -p "${BIN_DIR}"
for bin_name in kage-core kage; do
  if [[ -x "${APP_DST}/Contents/MacOS/${bin_name}" ]]; then
    sudo ln -sf "${APP_DST}/Contents/MacOS/${bin_name}" "${BIN_DIR}/${bin_name}"
  fi
done

echo "[6/6] Gerenciando LaunchAgent user-level (${LAUNCH_AGENT_LABEL})..."
if [[ "${INSTALL_LAUNCH_AGENT}" == "true" ]]; then
  LOG_DIR="${TARGET_HOME}/Library/Logs/dev.miyake.kagekoe"
  run_as_target_user mkdir -p "${TARGET_HOME}/Library/LaunchAgents" "${LOG_DIR}"
  EXEC_BIN="${APP_DST}/Contents/MacOS/kage"
  if [[ ! -x "${EXEC_BIN}" ]]; then
    echo "[erro] Binário '${EXEC_BIN}' ausente para registrar LaunchAgent (compile o binário 'kage' do Anel Externo)." >&2
    exit 1
  fi

  cat > "${PLIST_PATH}" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>${LAUNCH_AGENT_LABEL}</string>
  <key>ProgramArguments</key>
  <array>
    <string>${EXEC_BIN}</string>
    <string>run-scheduled-exports</string>
    <string>--quiet</string>
  </array>
  <key>RunAtLoad</key>
  <true/>
  <key>StartInterval</key>
  <integer>300</integer>
  <key>ProcessType</key>
  <string>Background</string>
  <key>LowPriorityIO</key>
  <true/>
  <key>Nice</key>
  <integer>10</integer>
  <key>StandardOutPath</key>
  <string>${LOG_DIR}/exporter.stdout.log</string>
  <key>StandardErrorPath</key>
  <string>${LOG_DIR}/exporter.stderr.log</string>
</dict>
</plist>
EOF
  chown "${TARGET_UID}:${TARGET_GID}" "${PLIST_PATH}" "${LOG_DIR}" 2>/dev/null || true
  chmod 644 "${PLIST_PATH}"
  run_as_target_user launchctl bootstrap "gui/${TARGET_UID}" "${PLIST_PATH}"
  echo "[ok] LaunchAgent registrado e ativo em ${PLIST_PATH}"
elif [[ "${INSTALL_LAUNCH_AGENT}" == "remove" && -f "${PLIST_PATH}" ]]; then
  rm -f "${PLIST_PATH}"
  echo "[ok] LaunchAgent removido."
fi

echo "[ok] KageKoe instalado e verificado em ${APP_DST}"
codesign -d -r- "${APP_DST}"
```

### 4.3 Design do `LaunchAgent` User-Level

- **Por que `LaunchAgent` em `~/Library/LaunchAgents/` e não `LaunchDaemon` em `/Library/LaunchDaemons/`?** Porque o daemon precisa ler `~/Meetings/`, `~/Library/Keychains/login.keychain-db` (segredos S3/WebDAV/Webhook via `keyring`) e pastas sincronizadas do usuário (iCloud Drive, Google Drive). Um `LaunchDaemon` roda como `root` fora da sessão GUI e perde acesso ao Keychain de login e permissões de usuário.
- **`StartInterval = 300` + `RunAtLoad = true`:** Em vez de depender de múltiplos `StartCalendarInterval` que não disparam enquanto o Mac está em *sleep*, o `launchd` executa `kage run-scheduled-exports --quiet` no login e a cada 5 minutos com I/O de baixa prioridade (`LowPriorityIO = true`, `ProcessType = Background`). O motor cron do `kage-mod-scheduler` no SQLite decide rapidamente (sem abrir WebView nem modelos de IA) se algum job venceu ou precisa de *catch-up* pós-hibernação.

### 4.4 Configuração Validada de `apps/desktop/src-tauri/tauri.conf.json`

Evolução recomendada sobre [`apps/desktop/src-tauri/tauri.conf.json`](../../apps/desktop/src-tauri/tauri.conf.json):

```json
{
  "$schema": "https://schema.tauri.app/config/2",
  "productName": "KageKoe",
  "version": "0.1.0",
  "identifier": "dev.miyake.kagekoe",
  "build": {
    "beforeBuildCommand": "npm --prefix ../ui run build",
    "beforeDevCommand": "npm --prefix ../ui run dev",
    "devUrl": "http://localhost:1420",
    "frontendDist": "../ui/dist"
  },
  "app": {
    "macOSPrivateApi": false,
    "windows": [
      {
        "label": "main",
        "title": "KageKoe",
        "width": 1120,
        "height": 760,
        "visible": false,
        "skipTaskbar": true,
        "contentProtected": true
      }
    ],
    "security": {
      "csp": "default-src 'self'; img-src 'self' asset: https://asset.localhost data: blob:; media-src 'self' asset: https://asset.localhost blob:; style-src 'self' 'unsafe-inline'; connect-src 'self' ipc: http://ipc.localhost http://127.0.0.1:*; object-src 'none'; base-uri 'self'; form-action 'self'"
    }
  },
  "bundle": {
    "active": true,
    "targets": ["app", "nsis", "appimage", "deb"],
    "macOS": {
      "signingIdentity": "KageKoe Local Dev",
      "entitlements": "./entitlements.plist",
      "infoPlist": "./Info.plist",
      "minimumSystemVersion": "14.2",
      "hardenedRuntime": true
    },
    "windows": {
      "webviewInstallMode": {
        "type": "embedBootstrapper"
      },
      "nsis": {
        "installMode": "perUser",
        "languages": ["PortugueseBR", "English"]
      }
    },
    "linux": {
      "appimage": {
        "bundleMediaFramework": false
      },
      "deb": {
        "depends": ["libpipewire-0.3-0", "libwebkit2gtk-4.1-0"]
      }
    }
  }
}
```

**Justificativas de Segurança da Configuração:**
- **`macOSPrivateApi: false`:** Toda a camada stealth (`NSWindow.sharingType = .none`, `NSPanel`, `collectionBehavior`, `ActivationPolicy::Accessory`) usa APIs públicas oficiais do AppKit (diretamente ou via `KageMacStealth`), evitando rejeições ou instabilidade em upgrades do macOS.
- **`csp` restrita:** Adiciona `media-src` para reprodução local de `.opus`/`.wav` via protocolo `asset:` e limita `connect-src` estritamente ao IPC local Tauri + loopback `127.0.0.1:*` (sidecar do `mod-voice-studio`), bloqueando exfiltração via `fetch` direto do WebView para domínios externos (todas as chamadas de API STT/LLM/Calendário ocorrem exclusivamente no backend Rust).
- **`bundle.targets`:** Evita `dmg` por padrão nos builds locais rápidos (substituído por `.app` instalado diretamente via `install-macos.sh` ou `.zip` portátil), mantendo `nsis`, `appimage` e `deb` para pipelines Windows/Linux.

### 4.5 Configuração Completa de `apps/desktop/src-tauri/Info.plist`

Evolução recomendada sobre [`apps/desktop/src-tauri/Info.plist`](../../apps/desktop/src-tauri/Info.plist):

```xml
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>LSUIElement</key>
  <true/>
  <key>LSApplicationCategoryType</key>
  <string>public.app-category.productivity</string>
  <key>LSMinimumSystemVersion</key>
  <string>14.2</string>
  <key>NSSupportsAutomaticTermination</key>
  <false/>
  <key>NSSupportsSuddenTermination</key>
  <false/>
  <key>NSMicrophoneUsageDescription</key>
  <string>KageKoe precisa do microfone para capturar sua voz localmente durante reuniões e ditado.</string>
  <key>NSAudioCaptureUsageDescription</key>
  <string>KageKoe precisa capturar o áudio do sistema localmente via Core Audio Process Tap para transcrever reuniões sem bots.</string>
  <key>NSSpeechRecognitionUsageDescription</key>
  <string>KageKoe usa o Apple Speech on-device para transcrição local de baixa latência.</string>
  <key>NSCalendarsFullAccessUsageDescription</key>
  <string>KageKoe lê eventos do calendário local para preencher título, participantes e automatizar gravações.</string>
  <key>NSCalendarsUsageDescription</key>
  <string>KageKoe lê eventos do calendário local para contexto de reuniões.</string>
  <key>NSAppleEventsUsageDescription</key>
  <string>KageKoe pode interagir com apps locais apenas quando acionado por automações explícitas do usuário.</string>
</dict>
</plist>
```

> [!IMPORTANT]
> **`NSSupportsSuddenTermination = false` e `NSSupportsAutomaticTermination = false`:** Impedem que o macOS envie `SIGKILL` imediato durante logout/restart enquanto `kage-core-audio` está finalizando o container Opus/WAV ou executando `WAL checkpoint` no SQLite. O processo recebe `SIGTERM`/`applicationShouldTerminate` para flush limpo.

### 4.6 Análise de `entitlements.plist` sob Hardened Runtime

O arquivo [`apps/desktop/src-tauri/entitlements.plist`](../../apps/desktop/src-tauri/entitlements.plist) mantém o princípio de **menor privilégio**:

```xml
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>com.apple.security.device.audio-input</key>
  <true/>
  <key>com.apple.security.network.client</key>
  <true/>
  <key>com.apple.security.personal-information.calendars</key>
  <true/>
</dict>
</plist>
```

E para os binários auxiliares de CLI (`entitlements-cli.plist`, usado por `kage-core` e `kage`):
- `kage-core` exige `com.apple.security.device.audio-input` e `com.apple.security.network.client` (para STT BYOK quando habilitado).
- `kage` herda esses dois mais `com.apple.security.personal-information.calendars` (para sincronização headless).

**Decisões explícitas de exclusão de entitlements perigosos:**
1. **`com.apple.security.app-sandbox` (Omitido intencionalmente):** O App Sandbox bloquearia o uso de `AudioHardwareCreateProcessTap` sem entitlements privados, o acesso transparente à pasta `~/Meetings/`, a leitura do modo portátil em qualquer disco e o disparo do sidecar Python `uv` em espaço de usuário.
2. **`com.apple.security.cs.allow-jit` e `com.apple.security.cs.allow-unsigned-executable-memory` (Omitidos):** O `WKWebView` executa JIT fora do processo host (nos XPC services do WebKit da Apple). Os motores `whisper.cpp` (Metal/CoreML) e `ort` (ONNX) linkados estaticamente ou em workers separados também não requerem JIT no processo principal Tauri.
3. **`com.apple.security.cs.disable-library-validation` (Omitido):** Como o sidecar pesado do `mod-voice-studio` (`uv` + Python/MLX/PyTorch) roda como **processo filho isolado** via HTTP local (`127.0.0.1`), suas extensões `.so`/`.dylib` em `~/.local` ou `./runtimes/` **nunca** são carregadas no espaço de endereço do `KageKoe.app` — preservando Library Validation integralmente no processo GUI principal.

### 4.7 `apps/desktop/src-tauri/capabilities/default.json` e Segurança da Ponte IPC

Evolução recomendada sobre [`apps/desktop/src-tauri/capabilities/default.json`](../../apps/desktop/src-tauri/capabilities/default.json):

```json
{
  "$schema": "../gen/schemas/desktop-schema.json",
  "identifier": "default",
  "description": "Capabilities mínimas da janela principal do KageKoe com Content Protection e controle stealth.",
  "windows": ["main"],
  "permissions": [
    "core:default",
    "core:window:allow-hide",
    "core:window:allow-show",
    "core:window:allow-set-content-protected",
    "core:window:allow-set-always-on-top",
    "core:window:allow-start-dragging",
    "core:tray:default",
    "global-shortcut:allow-register",
    "global-shortcut:allow-unregister"
  ]
}
```

**Regra de Segurança IPC:** Não conceder `plugin-fs:allow-write-all` nem `plugin-shell:allow-execute` genéricos ao WebView. Toda operação de arquivo (`recordings/`, `exports/`, `templates/`), criptografia (`age`/SQLCipher), acesso ao `SecretVault` ou execução de workers/sidecar passa por **comandos Rust tipados** (`#[tauri::command]`) com validação de path canônico (bloqueando path traversal `..`) no backend.

---

## 5. Item 3 — Modo Portátil vs. Modo Instalado e Empacotamento Windows / Linux

### 5.1 Resolução Determinística e Extensão de `WorkspacePaths`

O contrato atual em [`crates/core/kage-core-storage/src/lib.rs`](../../crates/core/kage-core-storage/src/lib.rs) resolve `WorkspacePaths` usando 3 fontes (`env_override`, `exe_dir.join("portable.mode")`, `default_user_dir`). Para atender completamente à especificação do Prompt 06 (incluindo detecção opcional de `./data`, `APPIMAGE` no Linux e separação entre dados humanos e estado interno do SO), especificamos:

**Prioridade Determinística de Resolução (Ordem Estrita):**
1. **`KAGE_KOE_DATA_DIR` (Variável de Ambiente):** Se definida e não-vazia → `RuntimeMode::Portable`, `workspace_root = PathBuf::from(val)`.
2. **Marcador Explícito `portable.mode` ao Lado do Executável Real:** Resolve `effective_exe_dir()` (no Linux, se `APPIMAGE` estiver definida, usa o diretório pai do arquivo `.AppImage`, pois `current_exe()` aponta para `/tmp/.mount_*`!). Se `effective_exe_dir.join("portable.mode").exists()` → `RuntimeMode::Portable`, `workspace_root = effective_exe_dir.join("data")`.
3. **Diretório `./data` Adjacente Gravável (Fallback Portátil Seguro):** Somente se `effective_exe_dir` **não** for um diretório protegido/de sistema (`/Applications/*`, `/usr/*`, `/opt/*`, `C:\Program Files*`), se `effective_exe_dir.join("data").is_dir()` e for gravável → `RuntimeMode::Portable`, `workspace_root = effective_exe_dir.join("data")`. *(Nota: exigir não-sistema evita ativação acidental de modo portátil caso alguém crie `/usr/local/bin/data`!)*
4. **Modo Instalado (Padrão):** `RuntimeMode::Installed`, `workspace_root = default_user_dir` (configurável em `config.toml`; padrão `~/Meetings` no macOS/Linux e `%USERPROFILE%\Meetings` no Windows).

### 5.2 Separação Estrita: `WorkspacePaths` vs. `AppRuntimeDirs`

| Camada | Modo Instalado (macOS) | Modo Instalado (Windows) | Modo Instalado (Linux — XDG) | Modo Portátil (Qualquer SO) |
| :--- | :--- | :--- | :--- | :--- |
| **Workspace Legível** (`recordings/`, `stories/`) | `~/Meetings/` | `%USERPROFILE%\Meetings\` | `~/Meetings/` | `<portable_root>/` |
| **Índice & Artefatos Core** (`_system/index.sqlite`, `models/`, `templates/`, `voiceprints/`) | `~/Meetings/_system/` | `%USERPROFILE%\Meetings\_system\` | `~/Meetings/_system/` | `<portable_root>/_system/` |
| **Configuração** (`config.toml`) | `~/Library/Application Support/dev.miyake.kagekoe/config.toml` | `%LOCALAPPDATA%\KageKoe\config\config.toml` | `~/.config/kage-koe/config.toml` | `<portable_root>/_system/config/config.toml` |
| **Logs Estruturados** | `~/Library/Logs/dev.miyake.kagekoe/` | `%LOCALAPPDATA%\KageKoe\logs\` | `~/.local/state/kage-koe/logs/` | `<portable_root>/_system/logs/` |
| **Runtimes Pesados** (`voice-studio` `uv`/Python) | `~/Library/Application Support/dev.miyake.kagekoe/runtimes/` | `%LOCALAPPDATA%\KageKoe\runtimes\` | `~/.local/share/kage-koe/runtimes/` | `<portable_root>/_system/runtimes/` |
| **Cofre de Segredos** | macOS Keychain (`dev.miyake.kagekoe`) | Windows Credential Manager | Secret Service (D-Bus) | `<portable_root>/_system/secrets.vault.age` |

> [!NOTE]
> **Por que `%LOCALAPPDATA%` e nunca `%APPDATA%` (Roaming) no Windows?** Os runtimes Python do Voice Studio e caches locais podem exceder gigabytes e não devem ser sincronizados em perfis de domínio corporativo/AD. Além disso, arquivos `.sqlite-wal` corrompem em pastas Roaming sincronizadas concorrentemente.

### 5.3 Fluxo de Resolução e Contrato Rust (`kage-core-storage`)

```mermaid
flowchart TD
    Start["Startup (KageKoe.app / kage / kage-core)"] --> Exe["Detectar effective_exe_dir (Trata APPIMAGE no Linux)"]
    Exe --> C1{"KAGE_KOE_DATA_DIR definida e nao vazia?"}
    C1 -- "Sim" --> Port["RuntimeMode::Portable (root = KAGE_KOE_DATA_DIR)"]
    C1 -- "Nao" --> C2{"Existe portable.mode em effective_exe_dir?"}
    C2 -- "Sim" --> Port2["RuntimeMode::Portable (root = effective_exe_dir/data)"]
    C2 -- "Nao" --> C3{"effective_exe_dir nao e pasta de sistema E ./data gravavel?"}
    C3 -- "Sim" --> Port2
    C3 -- "Nao" --> Inst["RuntimeMode::Installed (Workspace ~/Meetings + AppRuntimeDirs do SO)"]
    Port --> FSCheck["Validar suporte a file locks e xattrs (Alertar se exFAT)"]
    Port2 --> FSCheck
    Inst --> Ready["WorkspacePaths + AppRuntimeDirs prontos"]
    FSCheck --> Ready
```

Assinatura de API compatível com `crates/core/kage-core-storage/src/lib.rs` (extensão proposta mantendo compatibilidade retroativa):

```rust
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppRuntimeDirs {
    pub mode: RuntimeMode,
    pub config_dir: PathBuf,
    pub logs_dir: PathBuf,
    pub runtimes_dir: PathBuf,
    pub portable_vault_path: PathBuf,
}

impl AppRuntimeDirs {
    /// No modo portátil, encapsula config, logs, runtimes e cofre dentro de `<workspace_root>/_system/`
    /// garantindo zero rastros no sistema operacional anfitrião.
    pub fn from_workspace(paths: &WorkspacePaths, os_config_dir: &Path, os_logs_dir: &Path, os_data_dir: &Path) -> Self {
        match paths.mode {
            RuntimeMode::Portable => Self {
                mode: RuntimeMode::Portable,
                config_dir: paths.system_dir.join("config"),
                logs_dir: paths.system_dir.join("logs"),
                runtimes_dir: paths.system_dir.join("runtimes"),
                portable_vault_path: paths.system_dir.join("secrets.vault.age"),
            },
            RuntimeMode::Installed => Self {
                mode: RuntimeMode::Installed,
                config_dir: os_config_dir.to_path_buf(),
                logs_dir: os_logs_dir.to_path_buf(),
                runtimes_dir: os_data_dir.join("runtimes"),
                portable_vault_path: os_config_dir.join("secrets.vault.age"),
            },
        }
    }
}
```

**Edge Case em SSD Externo no macOS:** Caso o usuário carregue a pasta portátil em um SSD externo formatado em **exFAT/FAT32**, o macOS converte metadados extendidos em arquivos `._*` (AppleDouble), pode perder permissões de execução e compromete locks do SQLite. O bootstrap deve checar `statfs` (`f_fstypename`) no macOS e emitir aviso claro recomendando **APFS** para execução portátil em drive externo.

### 5.4 Empacotamento Windows (NSIS + `.zip` Portátil + Task Scheduler)

1. **Instalador NSIS (`KageKoe_0.1.0_x64-setup.exe`):**
   - Configurado em `tauri.conf.json` (`installMode: "perUser"` por padrão sem UAC; opção `/ALLUSERS` quando o autor optar por instalação máquina-wide).
   - Inclui bootstrapper WebView2 (`embedBootstrapper`), instala `KageKoe.exe`, `kage-core.exe` e `kage.exe` e registra `%LOCALAPPDATA%\Programs\KageKoe\` no `PATH` do usuário.
   - Stealth Win32: `set_content_protected(true)` aplica `SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE)` + `skipTaskbar: true`.
2. **Pacote `.zip` Portátil (`KageKoe_0.1.0_win64-portable.zip`):**
   - Contém `KageKoe.exe`, `kage-core.exe`, `kage.exe`, `portable.mode` (arquivo marcador vazio), `data/` pré-estruturado e `WebView2Loader.dll` (ou usa WebView2 Evergreen já presente no Windows 10/11). Zero gravação no Windows Registry.
3. **Agendador Windows (Task Scheduler sem Admin):**
   ```powershell
   $Exe = "$env:LOCALAPPDATA\Programs\KageKoe\kage.exe"
   schtasks /Create /F /SC MINUTE /MO 5 `
     /TN "KageKoe\ScheduledExporter" `
     /TR "`"$Exe`" run-scheduled-exports --quiet"
   ```
   Sem `/RL HIGHEST` (roda no contexto do usuário com acesso ao Windows Credential Manager e `%USERPROFILE%\Meetings`). Para habilitar *catch-up* imediato ao acordar da hibernação, aplica-se `StartWhenAvailable = true` via XML do Task Scheduler.

### 5.5 Empacotamento Linux (`AppImage` + `.deb` + `.tar.gz` Portátil + `systemd --user`)

1. **`AppImage` (`KageKoe_0.1.0_amd64.AppImage`):**
   - Execução direta sem `root` (`chmod +x`). Inclui `kage-core` e `kage` internamente e suporta modo portátil criando `portable.mode` no mesmo diretório do `.AppImage` (detectado via `env::var_os("APPIMAGE")` antes de `current_exe()`).
2. **Pacote `.deb` (`kage-koe_0.1.0_amd64.deb`) e Tarball Portátil (`kage-koe_0.1.0_linux-x64-portable.tar.gz`):**
   - `.deb` instala em `/usr/bin/kage-koe`, `/usr/bin/kage-core`, `/usr/bin/kage` e `.desktop` com `NoDisplay=true` opcional para manter perfil stealth. Tarball inclui `portable.mode` e script wrapper `run-portable.sh`.
3. **Agendador Linux (`systemd --user`):**
   Arquivos em `~/.config/systemd/user/`:
   ```ini
   # kage-koe-export.service
   [Unit]
   Description=KageKoe Headless Scheduled Exporter
   After=network-online.target

   [Service]
   Type=oneshot
   ExecStart=/usr/bin/kage run-scheduled-exports --quiet
   Nice=10
   IOSchedulingClass=best-effort

   [Install]
   WantedBy=default.target
   ```
   ```ini
   # kage-koe-export.timer
   [Unit]
   Description=Run KageKoe scheduled exports every 5 minutes

   [Timer]
   OnBootSec=1min
   OnUnitActiveSec=5min
   Persistent=true

   [Install]
   WantedBy=timers.target
   ```
   Habilitação em user-space: `systemctl --user daemon-reload && systemctl --user enable --now kage-koe-export.timer`. `Persistent=true` garante execução imediata após suspensão/reboot.

---

## 6. Item 4 — Segurança Local de Dados Sensíveis, Cofre de API Keys e Higiene Git

### 6.1 Modelo de Ameaças (Threat Model) e Princípios

| Ameaça | Escopo / Vetor | Mitigação Técnica | Limitação Declarada |
| :--- | :--- | :--- | :--- |
| **T1 — Vazamento em Git / Repositório** | Commit acidental de `.key`, `.p12`, `.sqlite`, `.opus`, `.env`, pesos ou API keys. | `.gitignore` endurecido + `.githooks/pre-commit` + `gitleaks` no CI. | Não substitui revisão ao adicionar novos tipos binários fora das regras. |
| **T2 — Backup Cloud / Sync Não Cifrado de Sessões Confidenciais** | Pasta `~/Meetings/` sincronizada para iCloud/Drive/rsync expondo áudio ou atas sensíveis. | Criptografia opt-in streaming **`age`** (`audio.opus.age`, `transcript.txt.age`, `summary.md.age`) + **SQLCipher** no índice. | Sem criptografia ativada, proteção depende de FileVault/BitLocker/LUKS do volume. |
| **T3 — Exposição de Chaves BYOK em Texto Claro** | Chaves Deepgram/OpenAI/Anthropic/S3 em `config.toml` ou variáveis globais. | Abstração **`SecretVault`** (`keyring` nativo no modo instalado; `secrets.vault.age` no modo portátil) + redação em logs (`[REDACTED]`). | Processo ativo em memória com UID do usuário pode ser inspecionado por malware com mesmo UID/root. |
| **T4 — Resíduo de Áudio Claro antes da Cifragem** | Gravar `.opus` em claro e cifrar só ao final deixa rastro nos blocos APFS/SSD (*copy-on-write* / *wear-leveling*). | Gravação **nativa em streaming cifrado (`age` X25519)** direto durante a captura quando a sessão é confidencial. | Em arquivos já gravados em claro e cifrados depois, o APFS/SSD pode reter blocos antigos em snapshots/unallocated space até TRIM/FileVault. |

### 6.2 Criptografia Opcional em Repouso: SQLCipher + `age` Streaming

#### Camada A — Índice SQLite Cifrado com SQLCipher (`_system/index.sqlite`)
- **Feature Flag Cargo:** `encrypted-db` em `kage-core-storage` habilitando `rusqlite` com `bundled-sqlcipher-vendored-openssl` (sem depender de OpenSSL do sistema operacional).
- **Chaveamento e Parâmetros:** Chave aleatória CSPRNG de 256 bits armazenada no `SecretVault` (`crypto.sqlcipher.master_key`), injetada via `PRAGMA key = "x'<64_hex_chars>'"` (zeroizada imediatamente com `zeroize::Zeroizing<String>`), acompanhada de `PRAGMA cipher_page_size = 4096; PRAGMA kdf_iter = 256000; PRAGMA journal_mode = WAL;`.
- **Migração Atômica Plaintext ↔ SQLCipher:** Realizada exclusivamente via comando explícito (`kage vault encrypt-db` / UI) usando `ATTACH DATABASE ... KEY ...` + `SELECT sqlcipher_export('target')`, verificando `PRAGMA integrity_check` e contagem de linhas FTS5 antes do swap atômico do arquivo.

#### Camada B — Gravações e Artefatos via `age` (`rage` / crate `age`)
- **Formato:** Padrão aberto `age-encryption.org/v1` (X25519 + HKDF-SHA256 + STREAM ChaCha20-Poly1305 em blocos de **64 KiB**). Permite interoperabilidade total com a CLI padrão `age`/`rage` caso o usuário queira recuperar um arquivo manualmente fora do KageKoe!
- **Propriedade Assimétrica Crítica:** Ao iniciar uma gravação marcada como confidencial (ou com `encryption.encrypt_recordings = "always" | "confidential_only"`), o pipeline usa apenas a **chave pública** (`age1...`) para abrir o `age::Encryptor::wrap_output` em streaming:
  - Chunks de `audio.opus` são cifrados em tempo real direto para `audio.opus.age.part` (zero arquivo `.opus` em claro no disco!) mantendo a garantia **anti-perda** (blocos ChaCha20-Poly1305 de 64 KiB gravados incrementalmente a cada ~4 segundos de Opus).
  - Ao encerrar a sessão (`SessionCompleted`), `audio.opus.age.part` é renomeado atomicamente para `audio.opus.age`, e `transcript.txt.age` / `transcript.json.age` / `summary.md.age` seguem o mesmo fluxo.
  - A **chave privada** (`AGE-SECRET-KEY-1...`) armazenada no `SecretVault` só é requisitada quando o usuário ou o `kage-mod-converter` precisa ler/reproduzir/transcrever o artefato cifrado.

```toml
# Trecho proposto em config/kage-koe.example.toml
[security.encryption]
encrypt_sqlite = false                # true -> usa SQLCipher em _system/index.sqlite
encrypt_recordings = "confidential_only" # "off" | "confidential_only" | "always"
age_recipient_pubkey = ""             # age1... gerada automaticamente no setup inicial do cofre
confidential_calendar_tags = ["#confidencial", "#rh", "#juridico", "1:1"]
```

### 6.3 Cofre Seguro de API Keys (`SecretVault`)

Para manter o Core desacoplado de frameworks de UI e evitar credenciais em arquivos TOML, o contrato `SecretVault` é definido como porta no Anel Interno (`kage-core-bus` ou `kage-core-storage`, já que `kage-core-stt` e `kage-core-router` precisam ler chaves STT BYOK sem depender de `crates/modules/*`):

```rust
use async_trait::async_trait;
use thiserror::Error;
use zeroize::Zeroizing;

/// Identificadores padronizados de segredos gerenciados pelo KageKoe.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum SecretKey {
    SttApiKey(String),          // ex: "deepgram", "soniox", "groq", "openai"
    LlmApiKey(String),          // ex: "anthropic", "openai", "gemini"
    CalendarOAuthRefresh(String), // ex: "google", "outlook", "icloud_app_pass"
    ExportDestinationCred(String), // ex: "s3_secret", "webdav_pass"
    SqlCipherMasterKeyHex,
    AgeIdentitySecret,
}

impl SecretKey {
    pub fn account_name(&self) -> String {
        match self {
            Self::SttApiKey(p) => format!("stt.{p}.api_key"),
            Self::LlmApiKey(p) => format!("llm.{p}.api_key"),
            Self::CalendarOAuthRefresh(p) => format!("calendar.{p}.token"),
            Self::ExportDestinationCred(d) => format!("export.{d}.cred"),
            Self::SqlCipherMasterKeyHex => "crypto.sqlcipher.master_key".to_string(),
            Self::AgeIdentitySecret => "crypto.age.identity".to_string(),
        }
    }
}

#[derive(Debug, Error)]
pub enum VaultError {
    #[error("segredo ausente no cofre: {0}")]
    NotFound(String),
    #[error("cofre portátil bloqueado; passphrase necessária")]
    Locked,
    #[error("falha no backend do cofre: {0}")]
    Backend(String),
}

/// Wrapper que impede vazamento acidental em Debug/logs.
#[derive(Clone)]
pub struct RedactedSecret(Zeroizing<String>);

impl RedactedSecret {
    pub fn new(raw: String) -> Self {
        Self(Zeroizing::new(raw))
    }

    pub fn expose(&self) -> &str {
        self.0.as_str()
    }
}

impl std::fmt::Debug for RedactedSecret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("RedactedSecret([REDACTED])")
    }
}

#[async_trait]
pub trait SecretVault: Send + Sync {
    async fn get(&self, key: &SecretKey) -> Result<RedactedSecret, VaultError>;
    async fn set(&self, key: &SecretKey, value: &RedactedSecret) -> Result<(), VaultError>;
    async fn delete(&self, key: &SecretKey) -> Result<(), VaultError>;
}
```

**Estratégia de Seleção de Backend em Runtime:**
1. **`RuntimeMode::Installed` → `OsKeyringVault` (crate `keyring` v3):**
   - macOS: `Security.framework` Keychain (`service = "dev.miyake.kagekoe"`, `account = key.account_name()`).
   - Windows: Windows Credential Manager (`dev.miyake.kagekoe:<account>`).
   - Linux: D-Bus Secret Service (`libsecret` / GNOME Keyring / KWallet).
2. **`RuntimeMode::Portable` → `PortableAgeVault` (`<root>/_system/secrets.vault.age`):**
   - Armazena mapa JSON cifrado com `age` (passphrase via scrypt/Argon2id ou keyfile protegido), mantendo o mapa descriptografado apenas em RAM zeroizável durante a sessão ativa, sem gravar nenhuma chave no Keychain da máquina hospedeira.
3. **Override Efêmero para Testes/Headless (`EnvReadOnlyVault`):**
   - Lê variáveis `KAGE_KOE_SECRET_<ACCOUNT_UPPER_SNAKE>` (ex.: `KAGE_KOE_SECRET_STT_DEEPGRAM_API_KEY`) apenas em leitura, sem persistência em disco.

### 6.4 Guardrails contra Vazamento em Git

O arquivo [`.gitignore`](../../.gitignore) atual já bloqueia `data/`, `recordings/`, `models/`, `runtimes/`, `*.sqlite*`, `*.opus`, `*.wav`, `*.flac`, `*.mp3`, `*.m4b`, `.env`, `*.key`, `*.crt`, `*.p12`, `*.pem` e `config/kage-koe.local.toml`. Deve ser complementado com:

```gitignore
# Criptografia, cofres, voiceprints e marcadores portáteis (NEVER COMMIT)
*.age
*.agekey
*.vault
portable.mode
voiceprints/
*.onnx
*.gguf
*.ggml
*.safetensors
*.log
```

**Pre-commit Hook Obrigatório (`.githooks/pre-commit`, ativado com `git config core.hooksPath .githooks`):**
- Bloqueia adição de arquivos correspondentes a extensões sensíveis (`.key`, `.p12`, `.pem`, `.crt`, `.agekey`, `.sqlite`, `.opus`, `.wav`).
- Bloqueia arquivos maiores que **10 MiB** (prevenindo commit acidental de modelos Whisper/Kokoro/ONNX).
- Executa `gitleaks protect --staged --no-banner` (quando instalado) + regex fallback buscando padrões `AGE-SECRET-KEY-1`, `-----BEGIN (RSA |EC |OPENSSH )?PRIVATE KEY-----`, `sk-[A-Za-z0-9]{20,}`, `gsk_[A-Za-z0-9]{20,}`, `AIza[0-9A-Za-z_-]{35}`.

### 6.5 Lembrete Opcional de Consentimento (LGPD / GDPR)

Para alinhamento ético e regulatório sem comprometer o sigilo visual em reuniões (`ADR-0002`):
- Configuração em `[compliance]`: `consent_reminder = "off" | "pre_record_hud" | "notification"`.
- Quando ativado (`pre_record_hud`), antes de iniciar captura `MeetingDualTrack`, exibe um lembrete discreto apenas na janela protegida local (`contentProtected = true`) perguntando se o usuário deseja confirmar ciência legal/consentimento antes de prosseguir — **nunca** injeta áudio na chamada nem altera o comportamento zero-bot.
- Registra opcionalmente `{ "consent_acknowledged_at": "...", "mode": "local_user_ack" }` em `metadata.json`.

---

## 7. Item 5 — Pipeline de Build Reprodutível (`justfile`, SwiftPM, Rust, Tauri v2 e GitHub Actions)

### 7.1 Evolução do SwiftPM Multi-Target (`native/macos-bridge/Package.swift`)

O arquivo atual [`native/macos-bridge/Package.swift`](../../native/macos-bridge/Package.swift) declara apenas um produto `KageMacBridge`. Para manter a **fronteira hexagonal** inclusive no código Swift nativo (evitando que `kage-core-cli` arraste `EventKit` ou `AppKit NSPanel`), o pacote Swift evolui para **4 targets especializados + 1 biblioteca agregadora opcional para a casca Tauri**:

```swift
// swift-tools-version: 5.9
import PackageDescription

let package = Package(
    name: "KageMacBridge",
    platforms: [
        .macOS(.v14)
    ],
    products: [
        .library(name: "KageMacAudio", type: .static, targets: ["KageMacAudio"]),
        .library(name: "KageMacSpeech", type: .static, targets: ["KageMacSpeech"]),
        .library(name: "KageMacStealth", type: .static, targets: ["KageMacStealth"]),
        .library(name: "KageMacCalendar", type: .static, targets: ["KageMacCalendar"]),
    ],
    targets: [
        .target(name: "KageMacFFI", path: "Sources/KageMacFFI"),
        .target(name: "KageMacAudio", dependencies: ["KageMacFFI"], path: "Sources/KageMacAudio"),
        .target(name: "KageMacSpeech", dependencies: ["KageMacFFI"], path: "Sources/KageMacSpeech"),
        .target(name: "KageMacStealth", dependencies: ["KageMacFFI"], path: "Sources/KageMacStealth"),
        .target(name: "KageMacCalendar", dependencies: ["KageMacFFI"], path: "Sources/KageMacCalendar"),
    ]
)
```

**Mapeamento de Linkagem Estática por Crate (`build.rs` com `#[cfg(target_os = "macos")]`):**
- `kage-core-audio/build.rs` → compila/linka apenas `KageMacAudio` (`-framework CoreAudio -framework AudioToolbox -framework AVFoundation`).
- `kage-core-stt/build.rs` → compila/linka apenas `KageMacSpeech` (`-framework Speech -framework AVFoundation`).
- `kage-mod-calendar/build.rs` → compila/linka apenas `KageMacCalendar` (`-framework EventKit`).
- `apps/desktop/src-tauri/build.rs` → compila/linka `KageMacStealth` (`-framework AppKit -framework Cocoa`) + `tauri_build::build()`.
- Além disso, `build.rs` emite `cargo:rerun-if-changed=../../../native/macos-bridge/Sources` e passa `-Wl,-rpath,/usr/lib/swift` quando necessário para runtime Swift concurrency (`libswift_Concurrency.dylib` já presente no macOS 14.2+).

### 7.2 Pinos de Reprodutibilidade

| Camada | Mecanismo de Pinagem |
| :--- | :--- |
| **Rust Toolchain** | `rust-toolchain.toml` na raiz fixando `channel = "1.83.0"` (ou versão mínima suportada pela árvore), `components = ["rustfmt", "clippy"]` e `targets` de cross/build. |
| **Dependências Rust** | `Cargo.lock` versionado no Git; todos os builds de release e CI executam com `--locked`. |
| **SwiftPM** | `native/macos-bridge/Package.resolved` (quando houver pacotes externos) + `MACOSX_DEPLOYMENT_TARGET=14.2`. |
| **Frontend UI** | `apps/desktop/ui/package-lock.json` (ou `pnpm-lock.yaml`) com instalação estrita via `npm ci`. |

### 7.3 Receitas Completas do `justfile` (Build em Um Comando)

Evolução do [`justfile`](../../justfile) existente mantendo todas as receitas atuais e adicionando compilação unificada Swift + Core + UI + Tauri + Empacotamento + Auditoria de Fronteira:

```justfile
set shell := ["bash", "-euo", "pipefail", "-c"]

export MACOSX_DEPLOYMENT_TARGET := "14.2"

# Lista tarefas disponíveis
default:
    @just --list

# === GATES DE QUALIDADE E FRONTEIRA HEXAGONAL ===

# Testa exclusivamente o Anel Interno (Core) para validar baixo acoplamento
test-core:
    cargo test --locked -p kage-core-bus -p kage-core-audio -p kage-core-vad -p kage-core-router -p kage-core-stt -p kage-core-diarization -p kage-core-storage -p kage-core-cli

# Audita que nenhuma crate kage-core-* depende de módulos externos ou Tauri
verify-boundaries:
    #!/usr/bin/env bash
    set -euo pipefail
    for crate in kage-core-bus kage-core-audio kage-core-vad kage-core-router kage-core-stt kage-core-diarization kage-core-storage kage-core-cli; do
      if cargo tree --locked -p "${crate}" | grep -E "kage-mod-|tauri|typst|docx-rs"; then
        echo "[erro] Violação da fronteira hexagonal detectada em ${crate}!" >&2
        exit 1
      fi
    done
    echo "[ok] Fronteira hexagonal do Core íntegra."

check:
    cargo check --locked --workspace

test:
    cargo test --locked --workspace

lint:
    cargo fmt --all -- --check
    cargo clippy --locked --workspace --all-targets -- -D warnings

# === PONTE SWIFT (macOS) ===

check-swift:
    find native/macos-bridge/Sources -name '*.swift' -exec swiftc -parse {} +

build-swift arch="arm64":
    swift build --package-path native/macos-bridge -c release --arch {{arch}}

# === BUILD & EMPACOTAMENTO EM UM ÚNICO COMANDO ===

build-core: test-core verify-boundaries
    cargo build --locked --release -p kage-core-cli --bin kage-core

build-ui:
    npm --prefix apps/desktop/ui ci
    npm --prefix apps/desktop/ui run build

# Compila SwiftPM + Core + Módulos + Frontend + Tauri v2 (.app assinado) em 1 comando.
# Errata 2026-12-06: o Swift usa `--arch arm64`, mas Cargo/Tauri exigem o triple `aarch64-apple-darwin`
# (`arm64-apple-darwin` não existe no Rust); `x86_64` é igual nos dois.
build-macos arch="arm64": test-core verify-boundaries (build-swift arch) build-core build-ui
    cargo tauri build --manifest-path apps/desktop/src-tauri/Cargo.toml --target {{ if arch == "arm64" { "aarch64" } else { arch } }}-apple-darwin --bundles app

# Monta pacote portátil macOS (.zip) contendo portable.mode + data/
package-macos-portable version="0.1.0" arch="arm64": (build-macos arch)
    #!/usr/bin/env bash
    set -euo pipefail
    OUT_DIR="dist/KageKoe-{{version}}-macos-{{arch}}-portable"
    rm -rf "${OUT_DIR}" "dist/KageKoe-{{version}}-macos-{{arch}}-portable.zip"
    mkdir -p "${OUT_DIR}/data"
    touch "${OUT_DIR}/portable.mode"
    ditto "apps/desktop/src-tauri/target/{{ if arch == "arm64" { "aarch64" } else { arch } }}-apple-darwin/release/bundle/macos/KageKoe.app" "${OUT_DIR}/KageKoe.app"
    cp "target/release/kage-core" "${OUT_DIR}/kage-core"
    ditto -c -k --sequesterRsrc --keepParent "${OUT_DIR}" "dist/KageKoe-{{version}}-macos-{{arch}}-portable.zip"

# === SETUP & INSTALAÇÃO LOCAL macOS ===

setup-macos-codesign:
    ./scripts/setup-macos-codesign.sh

install-macos:
    ./scripts/install-macos.sh

# === WINDOWS & LINUX ===

build-windows: test-core verify-boundaries build-ui
    cargo build --locked --release -p kage-core-cli --bin kage-core
    cargo tauri build --manifest-path apps/desktop/src-tauri/Cargo.toml --bundles nsis

build-linux: test-core verify-boundaries build-ui
    cargo build --locked --release -p kage-core-cli --bin kage-core
    cargo tauri build --manifest-path apps/desktop/src-tauri/Cargo.toml --bundles appimage,deb
```

### 7.4 Workflow Opcional de GitHub Actions Multi-OS (`.github/workflows/ci-release.yml`)

Seguindo o padrão de menor privilégio, pinagem de ações e proteção de segredos:

```yaml
name: CI & Multi-OS Build

on:
  push:
    branches: [main]
    tags: ["v*"]
  pull_request:
    branches: [main]
  workflow_dispatch:

permissions:
  contents: read

concurrency:
  group: ${{ github.workflow }}-${{ github.ref }}
  cancel-in-progress: true

jobs:
  core-boundary-gate:
    name: Core Isolation & Lint (${{ matrix.os }})
    runs-on: ${{ matrix.os }}
    strategy:
      fail-fast: true
      matrix:
        os: [ubuntu-22.04, macos-14, windows-latest]
    steps:
      - uses: actions/checkout@v4
      - uses: dtolnay/rust-toolchain@stable
        with:
          components: rustfmt, clippy
      - uses: Swatinem/rust-cache@v2
      - uses: extractions/setup-just@v2
      - name: Verify Core Hexagonal Boundary & Tests
        run: |
          just test-core
          just verify-boundaries
          just lint
      - name: Parse Swift Bridge (macOS)
        if: runner.os == 'macOS'
        run: just check-swift

  security-audit:
    name: Dependency & Secret Audit
    runs-on: ubuntu-22.04
    steps:
      - uses: actions/checkout@v4
        with:
          fetch-depth: 0
      - uses: gitleaks/gitleaks-action@v2
        env:
          GITHUB_TOKEN: ${{ secrets.GITHUB_TOKEN }}
      - uses: rustsec/audit-check@v2
        with:
          token: ${{ secrets.GITHUB_TOKEN }}

  build-desktop-matrix:
    name: Package (${{ matrix.target }})
    needs: [core-boundary-gate, security-audit]
    runs-on: ${{ matrix.os }}
    strategy:
      fail-fast: false
      matrix:
        include:
          - os: macos-14
            target: aarch64-apple-darwin
            bundles: app
          - os: windows-latest
            target: x86_64-pc-windows-msvc
            bundles: nsis
          - os: ubuntu-22.04
            target: x86_64-unknown-linux-gnu
            bundles: appimage,deb
    steps:
      - uses: actions/checkout@v4
      - uses: dtolnay/rust-toolchain@stable
      - uses: Swatinem/rust-cache@v2
      - uses: actions/setup-node@v4
        with:
          node-version: "22"
          cache: npm
          cache-dependency-path: apps/desktop/ui/package-lock.json
      - name: Install Linux System Dependencies
        if: runner.os == 'Linux'
        run: |
          sudo apt-get update
          sudo apt-get install -y libwebkit2gtk-4.1-dev libasound2-dev libpipewire-0.3-dev libssl-dev patchelf fuse
      - name: Build Swift Bridge (macOS)
        if: runner.os == 'macOS'
        run: swift build --package-path native/macos-bridge -c release --arch arm64
      - name: Build Core CLI & Tauri App (Unsigned/Ad-hoc in CI)
        env:
          # Nunca exportar chave privada do KageKoe Local Dev para o GitHub Actions
          APPLE_SIGNING_IDENTITY: "-"
        run: |
          cargo build --locked --release -p kage-core-cli --bin kage-core
          npm --prefix apps/desktop/ui ci
          npm --prefix apps/desktop/ui run build
          cargo tauri build --manifest-path apps/desktop/src-tauri/Cargo.toml --bundles "${{ matrix.bundles }}"
      - name: Upload Artifacts
        uses: actions/upload-artifact@v4
        with:
          name: kage-koe-${{ matrix.target }}
          path: |
            target/release/kage-core*
            apps/desktop/src-tauri/target/**/release/bundle/**
          retention-days: 14
```

> [!IMPORTANT]
> **Política de Chaves em CI:** A chave privada `KageKoe Local Dev` **nunca** é exportada como Secret para o GitHub Actions. Os artefatos macOS compilados na nuvem são assinados localmente na máquina do autor via `install-macos.sh` antes do uso (ou, em uma futura distribuição pública, substituídos por `APPLE_CERTIFICATE` Developer ID + Notarization via Secrets de ambiente protegido).

---

## 8. Checklist de Verificação, Riscos, Limitações e Governança da RFC

### 8.1 Checklist Objetivo de Testes e Aceitação

- [ ] **Fronteira Hexagonal:** `just test-core` e `just verify-boundaries` executam e passam em < 60s sem puxar `kage-mod-*`, `tauri`, `typst` ou `docx-rs`.
- [ ] **Setup Certificado Local:** `./scripts/setup-macos-codesign.sh` é idempotente na 2ª execução, cria exatamente 1 identidade `KageKoe Local Dev` válida e não gera prompt bloqueante no `codesign`.
- [ ] **Estabilidade TCC Pós-Recompilação:**
  1. Instalar `/Applications/KageKoe.app`, conceder Microfone, System Audio Recording, Speech Recognition, Calendário e Accessibility.
  2. Alterar uma string no código Rust/UI, executar `just build-macos && just install-macos`.
  3. Confirmar que `codesign -d -r- /Applications/KageKoe.app` manteve o mesmo `certificate root H"..."`, que o tap Core Audio **não** dispara o watchdog de silêncio (`silence_tcc_watchdog_ms`) e que todas as 5 permissões permanecem ativas sem novo prompt.
- [ ] **Instalação e CLI:** `which kage-core` e `which kage` apontam para `/usr/local/bin/`, `launchctl print gui/$(id -u)/dev.miyake.kagekoe.exporter` reporta `state = running`/`waiting` e `xattr -lr /Applications/KageKoe.app` não contém `com.apple.quarantine`.
- [ ] **Dual-Mode & Portabilidade:** Testes unitários em `kage-core-storage` cobrem precedência `KAGE_KOE_DATA_DIR` > `portable.mode` > `./data` > `Installed`, incluindo verificação `APPIMAGE` no Linux e encapsulamento completo de `AppRuntimeDirs` sem gravar em `~/Library`, `%LOCALAPPDATA%` ou `~/.config`.
- [ ] **Criptografia e Cofre:** Teste de roundtrip streaming `age` para áudio simulado > 50 MiB mantendo pico de RAM constante (< 10 MiB extras); teste de migração e FTS5 em SQLCipher; verificação de que `Debug` de `RedactedSecret` sempre imprime `[REDACTED]`.
- [ ] **Higiene Git:** `.githooks/pre-commit` bloqueia tentativa simulada de `git add` de arquivo `.p12`, `.agekey`, `.sqlite` e chave `sk-test...`.

### 8.2 Matriz de Riscos, Limitações e Mitigações

| Risco / Limitação | Impacto | Probabilidade | Mitigação Técnica |
| :--- | :--- | :--- | :--- |
| **`ScreenCaptureKit` no macOS 15+/26 captura janela mesmo com `sharingType = .none` em compartilhamento de tela inteira** | Alto (Stealth) | Alta | Documentado em `ADR-0002`: operar 100% headless por padrão, acionar *Panic Hide* (`Cmd+Shift+H`) + auto-hide ao detectar screen sharing. |
| **Apple atualiza políticas de `tccd` no macOS 26 exigindo reconfiança de root local** | Médio | Baixa–Média | Certificado local permanece no Keychain; runbook na Seção 3.5 diagnostica com `log show` e revalida em minutos. |
| **`kage-core` invocado por symlink em `/usr/local/bin/` pode falhar em checks de bundle se o symlink resolver incorretamente** | Médio | Média | Manter binário físico em `/Applications/KageKoe.app/Contents/MacOS/kage-core` com `__TEXT,__info_plist` embarcado; symlink apenas aponta para o executável assinado dentro do bundle. |
| **Desempenho/corrupção em modo portátil rodando de pendrive/SSD exFAT** | Alto (Dados) | Média | Checar tipo de filesystem na inicialização (`statfs` / `GetVolumeInformationW`) e alertar/bloquear escrita WAL recomendando APFS/NTFS/ext4. |
| **Perda da chave privada `age` ou passphrase do `secrets.vault.age` portátil** | Alto (Dados) | Baixa | Gerar kit de recuperação impresso/offline (`recovery-key.txt` exibido uma única vez no setup do cofre cifrado). |

### 8.3 Gatilhos de Revisão, Rollback e Teardown

- **Gatilhos de Revisão desta RFC:**
  1. Decisão de distribuir `KageKoe` publicamente para terceiros (gatilho obrigatório para migrar para Apple Developer ID + Notarization no macOS e EV/Trusted Signing no Windows, atualizando [`ADR-0003`](../adrs/0003-self-signed-local-codesign-tcc.md)).
  2. Inclusão de `apps/desktop/src-tauri` nos `members` principais de `Cargo.toml` ou criação do binário unificado `kage` fora de `crates/core/*`.
  3. Adoção obrigatória de SQLCipher por padrão caso a base de código exija OpenSSL/FIPS unificado.
- **Rollback e Teardown Limpo (macOS):**
  ```bash
  launchctl bootout "gui/$(id -u)/dev.miyake.kagekoe.exporter" 2>/dev/null || true
  rm -f "${HOME}/Library/LaunchAgents/dev.miyake.kagekoe.exporter.plist"
  sudo rm -rf /Applications/KageKoe.app /usr/local/bin/kage-core /usr/local/bin/kage
  rm -rf "${HOME}/Library/Application Support/dev.miyake.kagekoe" "${HOME}/Library/Logs/dev.miyake.kagekoe"
  tccutil reset All dev.miyake.kagekoe
  # Opcional (preserva reuniões por segurança): ~/Meetings/ nunca é apagado automaticamente.
  ```

### 8.4 Registro de Revisão (Separado da Resposta do Autor)

- **Feedback de Revisão (Pendente de Aprovação Humana):**
  - `[ ]` Confirmar escolha de `kage` como binário CLI separado no Anel Externo vs. subcomando headless do próprio binário `KageKoe` (`KageKoe --headless`).
  - `[ ]` Confirmar se a criptografia padrão inicial deve permanecer `"confidential_only"` (opt-in por sessão/tag para preservar interoperabilidade direta com Obsidian) ou `"always"`.
  - `[ ]` Aprovar evolução de `native/macos-bridge/Package.swift` para os 4 targets modulares (`KageMacAudio`, `KageMacSpeech`, `KageMacStealth`, `KageMacCalendar`) antes da implementação dos bridges em Swift.
- **Resposta do Autor:** Esta RFC consolida e endurece as decisões já aceitas em `ADR-0001`, `ADR-0002` e `ADR-0003`; não requer novo ADR imediatamente, devendo atualizar o `ADR-0003` apenas se o projeto evoluir para distribuição pública a terceiros.
