# Como testar o kage-koe (estado de 2026-12-10)

Há três níveis de teste. Os níveis 1 e 3 rodam em qualquer lugar; o nível 2 usa o microfone e o áudio do Mac, então **precisa rodar no seu terminal** (dispara pedidos de permissão do macOS na primeira vez e não funciona dentro de um agente).

## Onde rodar

Abra o Terminal na pasta do repositório (a mesma onde você já rodou os probes):

```bash
cd /Users/miyake-san/orca/workspaces/kage-koe/dogfish
git pull
```

Se preferir o checkout principal (`/Volumes/miyake-san-data/projects/kage-koe`), use lá a branch atual registrada em [`MEMORY.md`](../../MEMORY.md) (`git switch <branch>` e, se ela já estiver no GitHub, `git pull`). Todos os comandos abaixo partem da raiz do repositório.

---

## Nível 1: testes automáticos (sem hardware, ~1 min)

```bash
cargo test --workspace
```
Esperado: todas as linhas `test result: ok`, sem `FAILED`. Cobrem o barramento, o storage (sessões, busca, recuperação após crash, **FLAC**), o pipeline de áudio com backend simulado e o circuit breaker.

```bash
cargo test -p kage-core-audio --features macos-process-tap
```
Inclui a ponte Swift (só macOS). Lista os seus microfones sem abrir nenhum (não pede permissão). Para ver a lista:
```bash
cargo test -p kage-core-audio --features macos-process-tap -- --nocapture lists_input_devices
```

```bash
./scripts/verify-boundaries.sh
```
Esperado: termina em `verify-boundaries: OK` (o Core não depende de UI, módulos externos nem AppKit/EventKit).

---

## Nível 2: testes em hardware (no seu terminal)

### 2a. Captura rápida (`tap_probe`, 5 s)
```bash
cargo run -p kage-core-audio --features macos-process-tap --example tap_probe -- 5
```
Toque algum áudio e fale durante os 5 s. Esperado: `✓ OK` em **Sistema** e em **Microfone**.

### 2b. Pipeline completo + FLAC (`record_probe`)
```bash
cargo run -p kage-core-audio --features macos-process-tap --example record_probe -- 30
```
O segundo argumento (opcional) escolhe o microfone:

| Comando | Microfone |
|---|---|
| `… record_probe -- 30` ou `… -- 30 auto` | Padrão do sistema, exceto Bluetooth/virtual: aí usa o do MacBook |
| `… record_probe -- 30 default` | Sempre o padrão do sistema (com fone Bluetooth, força o modo chamada) |
| `… record_probe -- 30 BuiltInMicrophoneDevice` | Microfone do MacBook |
| `… record_probe -- 30 80-99-E7-0E-49-CF:input` | Microfone do Sony WH-1000XM5 |

Os UIDs aparecem na lista impressa no início de cada execução (`uid=…`).

**O que conferir na saída:**
1. `🎙 microfone em uso: <nome>` aparece **uma vez** (sem enxurrada de `StreamRestarted`).
2. Medidor: cerca de **48.000 frames/s nos dois canais** em todos os segundos; `✗ parado` indica problema.
3. Troque a saída (alto-falante ↔ fone) no meio: aparece `🔁 saída do sistema: …` e o medidor não para.
4. No fim: `✓ FLAC verificado amostra a amostra…` com o tamanho do WAV e do FLAC (o FLAC costuma ficar entre 40% e 60% do WAV).

**Onde ficam os arquivos:** numa pasta temporária impressa na saída, no formato
`/var/folders/…/T/kage-record-probe-<timestamp>/`, com `audio.wav` e `audio.flac`.

**Como ouvir e inspecionar:**
```bash
open "/var/folders/…/T/kage-record-probe-<timestamp>/audio.flac"
afinfo "/var/folders/…/T/kage-record-probe-<timestamp>/audio.flac"
```
O canal **esquerdo** é a sua voz (mic) e o **direito** é o áudio do sistema; com fone, ouça um lado de cada vez para conferir. O `afinfo` deve mostrar 2 canais, 48000 Hz.

### 2c. Converter qualquer WAV para FLAC e medir o tempo (`flac_convert`)
```bash
cargo run --release -p kage-core-storage --example flac_convert -- "<pasta>/audio.wav" "<destino>.flac"
```
Usa a mesma rotina do `finalize_session` e nunca altera o WAV de entrada. Referência medida em 2026-12-07 (MacBook Pro, gravação real de 31 s): **0,14 s em release** (225 vezes mais rápido que o tempo real; cerca de 16 s por hora de reunião) e 0,48 s em debug.

### 2d. Transcrição ao vivo (`live_probe`)
```bash
cargo run -p kage-core-cli --features macos-live --example live_probe -- 60
```
Argumentos opcionais: idioma (padrão `pt-BR`) e microfone (como no `record_probe`), por exemplo `-- 60 en-US BuiltInMicrophoneDevice`.

**Na primeira vez:** o macOS pede as permissões de **Reconhecimento de Fala**, **Microfone** e **Gravação de Áudio do Sistema** em nome de `live_probe` (não do terminal); aceite as três. Enquanto não houver assinatura persistente (ADR-0003), cada recompilação pode pedir de novo. Se o idioma não tiver o modelo on-device, o probe avisa: instale em *Ajustes › Teclado › Ditado* (ative o Ditado e adicione o idioma).

**O que conferir:**
1. Enquanto alguém fala e o reconhecedor está livre ("ao vivo quando livre"), aparece a legenda parcial ao vivo (`Você: …` / `Remoto: …`); se outro canal já estiver sendo reconhecido, a fala aguarda na fila (`● … falando…`) porque o macOS cancela tarefas concorrentes.
2. Logo depois do fim de cada frase (ou a cada 10 s em fala contínua, `aa924ce`), aparece `[mm:ss] Você: …` (sua voz) ou `[mm:ss] Remoto: …` (áudio do sistema; um vídeo do YouTube serve para testar).
3. No fim: `reconhecidas N de M, K ao vivo` deve ter **N = M**, com 0 sem resultado no prazo e 0 erros (em conversa por turnos, K perto de M), mais os níveis de cada canal e os caminhos de `audio.wav` e `transcript.txt`.
4. Com fone, sua voz fica só em "Você"; sem fone, o microfone também capta o vídeo pelos alto-falantes e parte dele aparece como "Você".

### 2e. Transcrição em lote por canal (`batch_transcribe`)
```bash
cargo run -p kage-core-cli --features macos-live --example batch_transcribe -- "<pasta>/audio.wav" pt-BR
```
O `live_probe` imprime no fim o comando exato com o caminho do seu `audio.wav`. Ele transcreve a gravação canal por canal (esquerda = Você, direita = Remoto) e grava `transcript-batch.txt` ao lado. Compare com o `transcript.txt` do probe ao vivo: os dois devem conter as mesmas frases.

**VAD:** sem configurar nada, usa o VAD de energia. Para usar o Silero v5:
```bash
./scripts/fetch-vad-assets.sh
export KAGE_SILERO_MODEL="$HOME/kage-teste/_system/models/silero-vad/silero_vad.onnx"
export ORT_DYLIB_PATH="$HOME/kage-teste/_system/runtimes/onnxruntime/libonnxruntime.dylib"
cargo run -p kage-core-cli --features macos-live --example live_probe -- 60
```
A linha inicial mostra `VAD: Silero v5` quando ele está ativo. O teste automático do Silero também passa a rodar:
`cargo test -p kage-core-vad --features silero -- --ignored`.

### 2f. Sessão de verdade (`kage-core record`)
O mesmo pipeline do `live_probe`, mas salvando uma sessão no workspace (pasta + índice SQLite). Use um workspace descartável e rode os outros comandos (`sessions`, `search`, `doctor`) **no mesmo terminal**, para o `export` valer:
```bash
export KAGE_KOE_DATA_DIR="$HOME/kage-teste"
cargo run -p kage-core-cli --features macos-live --bin kage-core -- record --title "Teste record"
```
Ctrl+C encerra. Opções: `--duration 60`, `--mic-only`, `--mic <default|auto|UID>` (padrão `default`: segue a entrada do sistema, headset incluído; `auto` evita Bluetooth e virtuais), `--lang en-US`, `--pid <PID>` (só o áudio de um app), `--tag <tag>`, `--no-transcribe`, `--json`.

> Os blocos deste guia não têm comentários `#` porque o zsh interativo, por padrão, não os aceita (`parse error near ')'`). Para aceitar: `setopt interactivecomments` (ou no `~/.zshrc`).

O binário é `kage-core`: as permissões são pedidas em nome dele (não do `live_probe`), então o macOS pergunta de novo na primeira vez.

### 2h. `models download` real (T02)
Baixa o modelo Silero do catálogo embutido com verificação SHA-256 (requer a CLI com `--features model-download`) num workspace descartável:
```bash
export KAGE_KOE_DATA_DIR="$HOME/kage-teste"
cargo run -p kage-core-cli --features model-download --bin kage-core -- models list
cargo run -p kage-core-cli --features model-download --bin kage-core -- models download silero-vad-v5
cargo run -p kage-core-cli --features model-download --bin kage-core -- models verify silero-vad-v5
```
Confira: `models download silero-vad-v5` baixa e instala em `$HOME/kage-teste/_system/models/silero-vad-v5` com `.verified.json`, e `verify` devolve `✓`; o silero usa trust-on-first-use (igual ao `fetch-vad-assets.sh`). Para fixar um SHA conhecido, exporte `SILERO_SHA256` antes.

### 2i. SecretVault no Keychain (T11; roda no seu terminal)
Os testes do `OsKeyringVault` tocam o Keychain e ficam `#[ignore]` (pedem permissão). Para rodar:
```bash
cd /Users/miyake-san/orca/workspaces/kage-koe/dogfish
cargo test -p kage-core-storage --lib vault::keyring_vault -- --ignored
```
Confira: a saída `test result: ok` com o teste `os_keyring_roundtrip_on_real_keystore`; o teste grava, lê e apaga a credencial `dev.miyake.kagekoe` (`llm.teste-mantenedor.api_key`). Se o macOS pedir permissão do Keychain, aceite.

### 2j. Backend `SpeechAnalyzer` (macOS 26) × `SFSpeechRecognizer` (T10)

A T10 adiciona o `SpeechAnalyzer` como segundo motor do Apple Speech. A política `Auto` (padrão) usa o analyzer quando o macOS é 26 ou mais e o asset do idioma está instalado; senão cai para o `SFSpeechRecognizer`, **sem baixar nada**. A variável `KAGE_APPLE_SPEECH_BACKEND` força um motor: `auto`, `analyzer` ou `legacy` (valor inválido é erro).

Rode cada bloco no **mesmo terminal**, na raiz do repositório (o `export` só vale nele).

**1. ABI e sondagem, sem pedir permissão:**
```bash
cargo test -p kage-core-stt --features macos-apple-speech --lib apple -- --nocapture
```
Esperado: 15 testes `ok` e a linha `Speech TCC: ... | analyzer disponível: true` neste macOS 26.

**2. `live_probe` com o analyzer forçado.** Fale frases curtas e longas, com o mic e o áudio do sistema (um vídeo) ao mesmo tempo, como na rodada 12:
```bash
export KAGE_APPLE_SPEECH_BACKEND=analyzer
```
```bash
cargo run -p kage-core-cli --features macos-live --example live_probe -- 60
```
Se aparecer erro de assets, a mensagem diz como instalar. O único passo que baixa é `apple::install_locale_assets("pt-BR")`, que ainda não tem comando de CLI: peça ao orquestrador um mini-exemplo, ou ative o idioma em *Ajustes › Teclado › Ditado*.

**3. `live_probe` com o legado**, mesma fala e mesmo áudio:
```bash
export KAGE_APPLE_SPEECH_BACKEND=legacy
```
```bash
cargo run -p kage-core-cli --features macos-live --example live_probe -- 60
```

**4. `Auto`.** Abra um terminal novo (sem a variável) e rode o mesmo `live_probe`. Com o idioma instalado, deve escolher o analyzer; com um idioma ainda não instalado para o analyzer, deve usar o legado.

**O que anotar e colar de volta:**
1. Falas reconhecidas × falas detectadas (esperado `N = M`, como a rodada 12: 14 de 14), erros e `timeouts`.
2. Latência: do fim da fala até o texto final, e o tempo da 1ª fala (carga do modelo; `.lingering` deve segurar o modelo entre falas).
3. Precisão: nomes próprios, números e pontuação, analyzer × legado.
4. Fala simultânea no mic e no sistema: aparece `[erro 301: ...]` ou fala perdida no analyzer? Mesmo que ele aceite concorrência, o `SequentialRecognizer` continua serializando. O resultado decide se ele pode virar paralelo (fora do escopo da T10).
5. Fala vazia ou ruído: sai um final vazio, ou um `[erro N: ...]` (o legado trata 1110/203 como final vazio)?
6. O analyzer exige a permissão de Reconhecimento de Fala? Hoje o código exige o mesmo status do legado, por conservadorismo.
7. O processo termina sem travar ao fim do `live_probe`.

### 2k. Whisper isolado: `kage-worker-stt` com o motor real (T17)

O worker e o protocolo já passam nos testes com um motor falso. O que falta é compilar e rodar o `WhisperEngine` de verdade (feature `whisper`, desligada por padrão porque o `whisper-rs` precisa de `cmake`). **O `WhisperEngine` nunca passou por type-check:** se o build falhar, cole o erro aqui. Não pede permissão do macOS.

Rode cada bloco no **mesmo terminal**, na raiz do repositório.

**1. Instalar o `cmake` e compilar o worker com Metal:**
```bash
brew install cmake
```
```bash
cargo build -p kage-worker-stt --features whisper-metal --release
```

**2. Baixar o modelo pequeno** (77 MB, SHA-256 oficial verificado pelo `ModelManager`):
```bash
cargo run -p kage-core-cli --features model-download -- models download whisper-tiny
```
Anote o caminho que o comando imprime ao terminar.

**3. Apontar para o modelo e para um WAV** (PCM 16 bits, mono, 16 kHz; serve o `samples/jfk.wav` do whisper.cpp ou uma gravação sua). Troque os dois caminhos:
```bash
export KAGE_WHISPER_MODEL="/caminho/impresso/pelo/download/ggml-tiny.bin"
```
```bash
export KAGE_WHISPER_WAV="/caminho/do/seu/audio.wav"
```
```bash
export KAGE_WHISPER_EXPECT="ask not"
```

**4. Teste real:**
```bash
cargo test -p kage-worker-stt --features whisper-metal --release --test whisper_real -- --ignored --nocapture
```

**O que anotar e colar de volta:** se o build compilou (e o erro, se não); o texto reconhecido; o tempo da 1ª chamada (carga do modelo) e das seguintes; se o processo do worker sai sozinho após o ocioso (`ps aux | grep kage-worker-stt` mostra vazio); e, se quiser, repita com o `whisper-large-v3-turbo-q5_0` (574 MB) para ver a RAM.

### 2l. CI no GitHub (T20; só depois do push)

O workflow `.github/workflows/ci.yml` nunca rodou. Nenhum linter de Actions estava instalado, e não existia alvo Linux para o `cargo check`. **Depois do push** (que é seu), abra a aba *Actions* do repositório, workflow **CI**, e confira os dois jobs: `linux` (fmt, clippy, test, boundaries) e `macos` (ponte Swift e clippy `macos-live`). Se quiser validar antes:
```bash
brew install actionlint
```
```bash
actionlint .github/workflows/ci.yml
```
Se o job `linux` falhar em "Dependências de sistema", confira os nomes dos pacotes apt (`pkg-config`, `libdbus-1-dev`). Se falhar em clippy ou test, cole o log: as causas prováveis (itens só de macOS sob `-D warnings`, `libdbus-sys`) estão no relatório da T20. **T21:** o job `linux` também é o primeiro a compilar e rodar o código só-Linux do worker de PDF (`setrlimit(RLIMIT_AS)`, `PR_SET_PDEATHSIG`); o teste a observar é `memory_hog_is_killed_with_a_memory_error` em `kage-mod-converter`.

### 2m. `kage convert` (T13; sem permissões do macOS)

Converte um Markdown em PDF e DOCX com o novo binário `kage`. Abra os arquivos e confira títulos, listas, tabelas, código e links:
```bash
cargo run -p kage-cli -- convert docs/handoff/tarefas.md --to pdf -o "$HOME/Desktop/tarefas.pdf"
```
```bash
cargo run -p kage-cli -- convert docs/handoff/tarefas.md --to docx -o "$HOME/Desktop/tarefas.docx"
```
Sem `--force`, o comando recusa sobrescrever um arquivo que já existe. Anote o que ficou feio (as tabelas largas do `tarefas.md` são um bom teste).

Desde a T21, o PDF é gerado num processo filho (`kage __pdf-worker`) com timeout de 30 s e limite de 1 GiB. Na 1ª execução depois de compilar, o macOS pode levar de 2 a 11 s avaliando o binário novo; não é travamento.

### 2n. Bleed gate e idioma por canal (T16; pede microfone e áudio do sistema)

Fique **sem fone**, com um vídeo falado tocando nos alto-falantes em volume normal. Em cada gravação de 90 s: uns 30 s calado, uns 30 s falando por cima do vídeo e uns 30 s com o vídeo pausado, falando. Primeiro com o gate ligado (padrão), depois desligado. Faça tudo no mesmo terminal, porque o `export` só vale nele:
```bash
export KAGE_KOE_DATA_DIR="$HOME/kage-teste"
```
```bash
cargo run -p kage-core-cli --features macos-live --bin kage-core -- record --title "Bleed ligado" --duration 90
```
```bash
cargo run -p kage-core-cli --features macos-live --bin kage-core -- record --title "Bleed desligado" --duration 90 --no-bleed-gate
```
```bash
cargo run -p kage-core-cli --bin kage-core -- sessions --limit 2
```
Esperado: na 1ª gravação, a linha "bleed gate: N falas do mic descartadas" com N > 0 e quase nenhuma fala do vídeo como "Você:"; na 2ª, o vídeo aparece também como "Você:"; nas duas, a sua voz aparece como "Você:". Compare os `transcript.txt` das duas pastas. Se a sua voz sumir por cima do vídeo, teste um limiar menor; se o eco passar, um maior:
```bash
cargo run -p kage-core-cli --features macos-live --bin kage-core -- record --title "Bleed 0.15" --duration 60 --bleed-ratio 0.15 --json
```
```bash
cargo run -p kage-core-cli --features macos-live --bin kage-core -- record --title "Bleed 0.35" --duration 60 --bleed-ratio 0.35 --json
```
Idioma por canal: com um vídeo em inglês, fale em português. As linhas "Remoto:" devem sair em inglês e as "Você:" em português. Se o modelo `en-US` não estiver instalado, a transcrição é desligada com um aviso que cita `en-US`:
```bash
cargo run -p kage-core-cli --features macos-live --bin kage-core -- record --title "Idiomas" --duration 60 --lang pt-BR --lang-remote en-US
```
Retranscrição com o gate do áudio gravado sem ele (troque `<pasta>` pela pasta da sessão "Bleed desligado"); a saída deve mostrar "bleed gate: N falas do mic descartadas":
```bash
cargo run -p kage-core-cli --features macos-live --bin kage-core -- transcribe "<pasta>/audio.flac" --title "Retranscricao com gate" --lang-remote en-US
```
Cole as linhas do resumo (falas descartadas, `--json`) e diga se a sua voz sumiu ou se o eco passou: isso calibra o `--bleed-ratio` padrão.

### 2o. Resumo com um LLM de verdade (T15; opcional, usa rede e o Keychain)

Grave a chave no Keychain por conta própria. O comando pede o valor sem eco; ela nunca aparece no terminal nem nos logs. Troque `anthropic` por `openai` ou `gemini` na conta, se for o caso:
```bash
security add-generic-password -U -s dev.miyake.kagekoe -a llm.anthropic.api_key -w
```
No mesmo terminal, escolha o provedor, a URL base e o modelo (troque `SEU_MODELO_AQUI` pelo id do modelo que quiser usar). Para outro provedor, `KAGE_LLM_KIND` vira `openai`, `gemini` ou `ollama`, e a URL base vira `https://api.openai.com`, `https://generativelanguage.googleapis.com` ou `http://127.0.0.1:11434`:
```bash
export KAGE_LLM_KIND=anthropic
export KAGE_LLM_BASE_URL=https://api.anthropic.com
export KAGE_LLM_MODEL=SEU_MODELO_AQUI
```
```bash
export KAGE_LLM_KIND=gemini
export KAGE_LLM_BASE_URL=https://generativelanguage.googleapis.com
export KAGE_LLM_MODEL=gemini-4-hydrogen

cargo test -p kage-mod-summarizer --test live_llm -- --ignored --nocapture
```
Esperado: o resumo em Markdown impresso, com `template_id: executive-minutes` e o provedor que respondeu no frontmatter, e o teste ok. Na 1ª leitura, o macOS abre uma janela dizendo que o binário de teste (`live_llm-…`) quer usar o item `dev.miyake.kagekoe` e pede "a senha das chaves 'login'": é a senha do seu usuário do Mac (a de login), e quem a confere é o próprio macOS, não o programa. Digite e clique em **Permitir** (ou **Sempre Permitir**). Ela aparece porque o item foi criado pelo `security` e só ele está liberado; como o binário de teste muda a cada compilação (ainda sem assinatura persistente, ADR-0003), a pergunta pode voltar depois de recompilar.

### 2p. Apple Speech: `speech status|install`, backend visível e fala vazia (T22; pede permissão de fala)

Substitui o passo "peça ao orquestrador um mini-exemplo" da §2j. Tudo no mesmo terminal, na raiz do repositório:
```bash
cargo build -p kage-core-cli --features macos-live
```
```bash
./target/debug/kage-core speech status pt-BR
```
```bash
./target/debug/kage-core speech install pt-BR
```
Esperado: a permissão, as linhas do SpeechAnalyzer e do SFSpeechRecognizer e "em uso (KAGE_APPLE_SPEECH_BACKEND=auto)"; o `install` pode baixar centenas de MB e termina com "✓ assets instalados". Mensagem para um idioma sem assets (deve citar "SpeechAnalyzer" e "kage-core speech install ja-JP"):
```bash
export KAGE_APPLE_SPEECH_BACKEND=analyzer
```
```bash
./target/debug/kage-core record --lang ja-JP --duration 5
```
Backend e silêncio no `live_probe` (fique uns 10 s calado; não deve aparecer `[erro 1110…]` nem linhas vazias no transcript). Repita com `legacy`:
```bash
cargo run -p kage-core-cli --features macos-live --example live_probe -- 60
```
```bash
export KAGE_APPLE_SPEECH_BACKEND=legacy
```
```bash
cargo run -p kage-core-cli --features macos-live --example live_probe -- 60
```
Num terminal novo (sem a variável), idiomas diferentes por canal; a linha "Gravando" deve mostrar o backend de cada canal, e o `transcript.json` da sessão deve ter `"language": "pt-BR"` nos segmentos LocalMic e `"en-US"` nos SystemAudio (T29). Depois, uns 2 min com falas curtas e silêncios para conferir que a memória do `kage-core` não cresce entre falas (Monitor de Atividade):
```bash
./target/debug/kage-core record --lang pt-BR --lang-remote en-US --duration 20
```
```bash
./target/debug/kage-core --json record --duration 120
```
No `--json`, `analysis_disabled` deve sair `null` e `analysis_dropped_ms` `0` (T28). Cole qualquer `[erro N: … (domínio código)]` que aparecer.

### 2q. Retranscrever uma sessão (T18; pede permissão de fala)

Troque `<ID>` pelos 8 primeiros caracteres de um `session_id` do `sessions --json`, e `<termo>` por uma palavra do `transcript.txt` atual:
```bash
./target/debug/kage-core sessions --limit 3 --json
```
```bash
./target/debug/kage-core transcribe --session <ID> --lang pt-BR
```
```bash
./target/debug/kage-core search <termo>
```
```bash
./target/debug/kage-core transcribe --session ffffffff
```
Esperado: a pasta da sessão ganha `transcript.prev.json` (igual ao `transcript.json` de antes), o `search` acha a mesma sessão, o número de sessões não muda e o id inexistente dá "nenhuma sessão com o id" com código 1.

### 2r. Whisper na CLI (T17, T26, T23; sem permissão do macOS, precisa de `cmake`)

Substitui a §2k para quem quiser testar pela CLI. O `WhisperEngine` nunca foi compilado: se o build falhar, cole o erro.
```bash
brew install cmake
```
```bash
cargo build -p kage-worker-stt --features whisper-metal --release
```
```bash
cargo build -p kage-core-cli --features model-download --release
```
```bash
./target/release/kage-core models download whisper-tiny
```
Troque o caminho por um `.wav` PCM 16 bits ou um `audio.flac` de sessão, e `COLE_O_ID` por um id do `sessions --json`:
```bash
./target/release/kage-core transcribe "/caminho/do/audio.flac" --engine whisper --model whisper-tiny --lang pt-BR --lang-remote en-US
```
```bash
./target/release/kage-core transcribe --session COLE_O_ID --engine whisper --model whisper-tiny
```
```bash
ps aux | grep kage-worker-stt
```
Cole: se compilou, o `transcript.txt`, o tempo total, se o macOS pediu alguma permissão (não deveria) e se o `ps` mostra o worker ainda vivo depois do comando (não deveria).

### 2s. Logs (T19; sem permissão do macOS)

Os logs ficam em `~/Library/Logs/dev.miyake.kagekoe/<app>.AAAA-MM-DD.jsonl` (no modo portátil, em `<raiz>/_system/logs`). Teste num diretório temporário:
```bash
export KAGE_KOE_DATA_DIR=/tmp/kk-t19
```
```bash
cargo run -q -p kage-core-cli --bin kage-core -- -v search reuniao
```
```bash
ls -l /tmp/kk-t19/_system/logs
```
```bash
cat /tmp/kk-t19/_system/logs/kage-core.*.jsonl
```
Esperado: `-v` mostra "comando iniciado"/"comando concluído", o arquivo tem permissão `-rw-------` e não contém o termo `reuniao`.

### 2t. Lote 7: linha do tempo, finais vazios, tap ocioso e `speech status` (T31–T34; pede permissão de fala)

Tudo na raiz do repositório. Compile uma vez (o worker e o `kage-core` em release da §2r continuam valendo para o Whisper):
```bash
cargo build -p kage-core-cli --features macos-live
```

**T34, `speech status`.** O primeiro nunca abre o prompt do macOS; o segundo pede a permissão se ela ainda não foi pedida e depois mostra o estado real (com os assets do `pt-BR` instalados: SpeechAnalyzer "pronto" e "em uso … SpeechAnalyzer"); no `--json`, o aviso sai no stderr e o stdout tem só o JSON. Como o `record` de 2026-12-18 já pediu a permissão, é normal o segundo vir direto, sem aviso:
```bash
./target/debug/kage-core speech status --no-prompt pt-BR
```
```bash
./target/debug/kage-core speech status pt-BR
```
```bash
./target/debug/kage-core --json speech status pt-BR
```

**T31 + T32, linha do tempo e finais vazios.** Grave 90 s: fale no mic desde o começo, sem nada tocando nos primeiros ~10 s; aos ~10 s comece um vídeo com fala; aos ~50 s pause o vídeo por ~10 s e retome até o fim:
```bash
./target/debug/kage-core --json record --duration 90
```
Retranscreva a mesma sessão com o Whisper (troque `COLE_O_ID` pelo `session_id` do JSON):
```bash
./target/release/kage-core transcribe --session COLE_O_ID --engine whisper --model whisper-tiny
```
Na pasta da sessão, compare os `start_ms` dos segmentos `SystemAudio` entre `transcript.prev.json` (ao vivo) e `transcript.json` (Whisper sobre o arquivo). Esperado: a mesma fala começa com diferença de no máximo ~1 s (antes eram ~9 s); os `LocalMic` continuam batendo; `audio_seconds` perto de 90 (e não 90 mais a pausa); nenhum segmento só com pontuação (`"."`) nos dois arquivos. Cole os pares de `start_ms` do `SystemAudio`, o `audio_seconds` e o `transcript.txt`.

**T33, tap ocioso.** Duas rodadas de 60 s no mesmo terminal. Em cada uma, espere 20 s sem nada tocando e depois dê play num vídeo com fala logo no começo. Rodada A (watchdog ligado): deve sair uma linha `[captura] StreamRestarted … stalled_ms: 1500 …` e logo depois uma única `[captura] áudio do sistema ocioso: nada tocando`, sem mais nenhuma até o vídeo tocar:
```bash
./target/debug/kage-core record --duration 60 --lang pt-BR
```
Rodada B (reconstrução por falta de frames desligada; não deve aparecer nenhum `StreamRestarted` do sistema). O `export` só vale neste terminal, e o `unset` volta ao normal:
```bash
export KAGE_TAP_WATCHDOG=off
```
```bash
./target/debug/kage-core record --duration 60 --lang pt-BR
```
```bash
unset KAGE_TAP_WATCHDOG
```
Compare A e B: a primeira frase do vídeo entrou no `transcript.txt` das duas? Se em B o áudio do sistema voltar sozinho quando o vídeo começa (tanto ou mais do início do vídeo quanto em A), a reconstrução ociosa é dispensável. Cole as duas saídas.

### 2u. Lote 8: lacunas no `ingest.rs` e atraso do reamostrador (T38; pede microfone e áudio do sistema)

A T38 é coberta por testes sintéticos (lacuna de 10 e 20 min em segundos, anéis cheios, trocas de taxa). O hardware só confirma que a gravação real não regrediu. Tudo na raiz do repositório, no mesmo terminal. Compile uma vez:
```bash
cargo build -p kage-core-cli --features macos-live
```
Grave 90 s como na §2t: fale no mic desde o começo, sem nada tocando nos primeiros ~10 s; aos ~10 s comece um vídeo com fala; aos ~50 s pause o vídeo por ~10 s e retome até o fim:
```bash
./target/debug/kage-core --json record --duration 90
```
Esperado: nenhuma linha "análise descartada", `audio_seconds` perto de 90, sessão `completed`, e os `start_ms` do `SystemAudio` ao vivo (`transcript.json`) iguais aos do Whisper sobre o arquivo como na T31 (31.744, 41.760 e 51.776 ms na sessão `ed28b5f0`), sem piora. O ganho de ~10–15 ms da análise não aparece na segmentação do Whisper: o que se confere é que nada piorou.

Troca de taxa no meio da sessão (caminho do `flush` compensado). Com fone Bluetooth, aos ~20 s troque a saída de áudio (alto-falante para o fone, ou o inverso). Esta é a mesma situação do §4.0 do Marco 0 (troca de saída durante a captura); se o roteiro do §4.0 pedir mais do que isso, siga o dele:
```bash
./target/debug/kage-core record --duration 60 --lang pt-BR
```
Esperado: sessão `completed`, `transcript.txt` com a fala de antes e depois da troca e arquivo com cerca de 60 s (confira com `./target/debug/kage-core sessions`). Se algo falhar, cole a saída e o `metadata.json` da sessão.

### 2v. Lote 9: dispositivo padrão, som contínuo e sistema zerado (T40–T42; pede microfone, áudio do sistema e fala)

> ✅ **Rodado em 2026-12-28** (as três, com Silero); resultado na seção "Lote 9" de [`tarefas.md`](tarefas.md). Não precisa repetir.

Três gravações, na raiz do repositório. Use um terminal **sem** `KAGE_SILERO_MODEL` nem `ORT_DYLIB_PATH`, para o VAD de energia (T41) ser testado junto. Compile uma vez:
```bash
cargo build --release -p kage-core-cli --features macos-live --locked
```

**A. Começar com o headset (T40, T41 e T42).** Conecte o fone e deixe-o como entrada e saída padrão. Toque um vídeo com fala e fale sem parar. Aos 30 s pause o vídeo por 15 s e retome:
```bash
./target/release/kage-core record --title "T40 headset" --duration 60
```
Esperado: `🎙 mic` com o nome do fone; suas falas transcritas até o fim; um único `⚠ áudio do sistema em silêncio absoluto há 10 s` durante a pausa. O som do fone fica em qualidade de chamada: é o custo aceito.

**B. Trocar no meio, nos dois sentidos (T40, e a gravação longa que faltava da T38).** Comece com entrada e saída no MacBook e o vídeo tocando. Em Ajustes › Som: aos 20 s mude a entrada para o fone; aos 40 s, a saída para o fone; aos 60 s volte a entrada; aos 80 s volte a saída:
```bash
./target/release/kage-core record --title "T40 trocas" --duration 100
```
Esperado: uma linha `🎙 mic` por troca de entrada e uma `🔁 saída do sistema` por troca de saída (o macOS pode trocar as duas juntas); cerca de 100 s gravados, 0 frames descartados e uma lacuna de ~2–3 s no mic ao entrar no fone.

**C. Desligar o fone gravando (T40).** Comece com o fone como entrada e saída e desligue-o aos 20 s. Continue falando:
```bash
./target/release/kage-core record --title "T40 fone desligado" --duration 60
```
Esperado: `🎙 mic` com o microfone do MacBook em poucos segundos (no máximo um `⚠ mic` antes) e gravação até 60 s.

Como ler a saída:
- Uma ou duas linhas `StreamRestarted` com `taxa do microfone mudou para … Hz` ao entrar no fone são normais.
- Três ou mais em poucos segundos significam taxa oscilando. O esperado é sair `⚠ mic: … não está entregando áudio de forma estável` e as linhas pararem. Se continuarem, é defeito.
- Em B, ouça o `audio.flac` (esquerda = mic, direita = sistema): a voz não pode ficar acelerada, lenta nem fora de sincronia depois das trocas.

Cole a saída completa das três.

### 2w. Lote 10: certificado local e base do app (T43 a T46)

**Certificado (T43), quando quiser antes da T51.** Cria o `KageKoe Local Dev` no Keychain de login. Pede a senha do Mac duas vezes: para liberar a chave ao `codesign` e para marcar o certificado como confiável.
```bash
just test-scripts
./scripts/setup-macos-codesign.sh
./scripts/setup-macos-codesign.sh
security find-identity -v -p codesigning
```
Esperado: a segunda execução diz "Nada a fazer", e a lista mostra **uma** `KageKoe Local Dev`. Se a liberação da chave falhar, o script para e mostra o comando para repetir só essa etapa: cole a saída aqui antes de tentar outra coisa.

**O resto está no roteiro do app, §2x.**

### 2x. Aceite do app (T44, T47 a T51; pede microfone, áudio do sistema e fala)

As etapas 1 a 3 dizem se o app serve para o uso diário. As etapas 4 e 5 podem ser feitas aos poucos, durante o uso. Se algo falhar, pare na etapa e mande o que apareceu.

**Etapa 1: instalar (uma vez).** Na pasta do repositório. O primeiro comando cria o certificado e pede a senha do Mac duas vezes; se já o criou, ele diz "Nada a fazer". O último pede a senha de administrador.
```bash
cd /Users/miyake-san/orca/workspaces/kage-koe/dogfish
just setup-macos-codesign
just build-macos
just install-macos
```
Esperado: termina com `[ok] KageKoe instalado e verificado em /Applications/KageKoe.app.`

**Etapa 2: conferir a detecção de fala, antes de gravar.** Não pede permissão. Também recupera sessões interrompidas em `~/Meetings`, como o app faz ao abrir.
```bash
/Applications/KageKoe.app/Contents/MacOS/kage-core doctor
```
Esperado: `Detector de fala: Silero v5` e `ONNX Runtime: carregada (do KageKoe.app)`. Se disser `energia`, mande a saída: o app grava do mesmo jeito, com uma detecção mais simples.

**Etapa 3: o essencial (cerca de 10 minutos).**
```bash
open /Applications/KageKoe.app
```
1. Aparece só o ícone na barra de menus, nada no Dock. O menu mostra "Pronto".
2. No menu, "Permitir reconhecimento de fala…" e aceitar.
3. Com um vídeo com fala tocando, `⌘⇧R`: aceitar microfone e áudio do sistema. O menu mostra "Gravando desde…".
4. No menu, "Mostrar legenda": o texto aparece embaixo, sem roubar o foco, com "Você" e "Reunião".
5. `⌘⇧M` para marcar; `⌘⇧H` esconde a legenda e a gravação continua; `⌘⇧R` para.
6. No menu, "Abrir janela": a sessão aparece como "Sem título". Tocar o áudio, clicar numa frase e no marcador: o áudio vai ao ponto certo.
7. Escrever uma nota e sair logo com `⌘Q`. Abrir de novo: a nota está completa.
8. Iniciar outra gravação e escolher "Sair do KageKoe" com ela em curso. Abrir de novo: a sessão está como "Concluída", com o áudio inteiro.
9. Rodar `just install-macos` de novo, abrir e gravar: **nenhuma permissão é pedida outra vez**.

**Etapa 4: privacidade, antes de usar numa reunião de verdade.**
1. Com a janela e a legenda abertas, compartilhar a tela numa chamada de teste no Zoom, no Meet e no Teams, um de cada vez: as duas somem em até 2 s e não voltam sozinhas. Anotar qual falhou. A detecção nunca foi calibrada com compartilhamentos reais; a garantia é `⌘⇧H`.
2. Em chamada, sem compartilhar: a legenda continua visível.
3. Uma captura de tela com a janela aberta: anotar se ela aparece na imagem.

**Etapa 5: casos raros, quando der.**
1. Gravar com headset e desligá-lo no meio.
2. Forçar o encerramento durante uma gravação e reabrir em seguida: em cerca de 35 s ela aparece como recuperada.
3. Rodar `just install-macos` durante uma gravação: ela é fechada antes da troca, ou o instalador desiste sem trocar nada.
4. Encerrar a sessão do macOS gravando; reabrir e conferir a gravação.
5. Mudar `notes.md` em outro editor com texto novo na janela: as duas versões aparecem para escolher.
6. Whisper, opcional: escolher um id da lista, baixá-lo e retranscrever uma sessão com ele. Durante a execução, o `kage-worker-stt` aparece no Monitor de Atividade e some no fim.
```bash
/Applications/KageKoe.app/Contents/MacOS/kage-core models list
/Applications/KageKoe.app/Contents/MacOS/kage-core sessions
```

Os roteiros completos, caso a caso, estão nas fichas T47 a T50 de [`tarefas.md`](tarefas.md).

### 2g. Transcrever um arquivo com `kage-core transcribe` (T01)

Depois de uma sessão real de `record` (que gera `audio.flac` + `transcript.txt`), transcreva o `audio.flac` de novo com o `transcribe` e compare o resultado com o `transcript.txt` original. Use um workspace descartável e rode no **mesmo terminal**:
```bash
export KAGE_KOE_DATA_DIR="$HOME/kage-teste"
cargo run -p kage-core-cli --features macos-live --bin kage-core -- transcribe "<pasta>/audio.flac" --title "Retranscrição"
```
Opções: `--lang pt-BR`, `--tag <tag>` (repetível), `--channel mic|system` (para áudio mono; padrão `system`), `--json`.

**O que conferir:**
1. O comando sai com `✓ Sessão salva em …/recordings/…` e o `metadata.json` da nova sessão tem `"status": "completed"`.
2. A pasta da nova sessão tem `audio.flac` (FLAC verificado), `transcript.txt`, `transcript.json` e `metadata.json`.
3. `cargo run -p kage-core-cli -- sessions` lista as duas sessões (a original e a retranscrição) como `completed`; `cargo run -p kage-core-cli -- search "<palavra-dita>"` acha a retranscrição, mesmo sem acento.
4. Compare os `transcript.txt` (ex.: `diff`): num áudio limpo, o teor das falas **coincide**, embora a segmentação/timing possa diferir um pouco. Reporte se alguma fala sumiu ou errou por completo.
5. Com áudio estéreo (mic + sistema), as linhas aparecem com `Você:` e `Remoto:` na mesma convenção do `record`.

> Se a retranscrição não pedir/falhar em permissão de Reconhecimento de Fala, libere em Ajustes › Privacidade e Segurança › Reconhecimento de Fala e rode de novo.

**O que conferir:**
1. As frases aparecem como no `live_probe`, e a linha de status mostra `⏺ mm:ss` com a legenda parcial ao vivo (`Você: …` / `Remoto: …`) quando o reconhecedor está livre, ou `● … falando…`.
2. Depois do Ctrl+C: `… encerrando`, e então `✓ Sessão salva em …/recordings/…` com `audio.flac`, `transcript.txt` e `reconhecidas N de M` (**N = M**).
3. `cargo run -p kage-core-cli -- sessions` lista a sessão como `completed`, com o número de segmentos; `cargo run -p kage-core-cli -- search <palavra dita>` a encontra, mesmo sem acento.
4. Sem permissão de fala (ou com `--no-transcribe`), o áudio é gravado do mesmo jeito, com o aviso `transcrição desligada`.

**Crash (DoD do Marco 0):** durante um `record`, em outro terminal, rode `pkill -9 -f "kage-core record"`. Espere 30 s (um `.part` mais novo que isso é tratado como gravação ativa) e rode `cargo run -p kage-core-cli -- doctor`: deve mostrar `Áudios .part reparados: 1` e `Sessões interrompidas fechadas: 1`, e a sessão vira `recovered`, com quase todo o áudio (≥ 90%) e as frases já salvas.

### Se algo der errado

| Sintoma | O que fazer |
|---|---|
| `⚠ … silêncio absoluto no áudio do sistema` | Ajustes › Privacidade e Segurança › **Gravação de Áudio do Sistema**: libere o Terminal, ou toque algum áudio durante o teste |
| Microfone com `0` frames ou `-6` | Ajustes › Privacidade e Segurança › **Microfone**: libere o Terminal; rode de novo com `BuiltInMicrophoneDevice` |
| `microfone não encontrado` | O UID mudou ou o dispositivo foi desconectado; pegue o UID na lista do início |
| Erro `-3` / `-4` / `-5` | Falha ao criar o tap / o aggregate / iniciar o I/O: me mande o log completo |
| `✗ Falha na conversão FLAC` | Me mande a mensagem; o WAV continua intacto |
| `zsh: abort` logo ao pedir permissão | O TCC barrou o pedido. Rode `cargo run -p kage-core-cli --example tcc_check` (deve mostrar `✓ o filho é o próprio responsável`) e me mande o relatório `~/Library/Logs/DiagnosticReports/live_probe-*.ips` mais recente |
| `✗ Reconhecimento de Fala: Denied` | Ajustes › Privacidade e Segurança › **Reconhecimento de Fala**: libere o Terminal |
| `✗ pt-BR: o modelo on-device não está instalado` | Ajustes › Teclado › **Ditado**: ative e adicione o idioma; espere o download |
| Falas detectadas, mas nenhuma frase final | Me mande a saída; pode ser o idioma errado (2º argumento) ou o modelo ainda baixando |
| Muitas falas falsas com ruído de fundo | Use o Silero (`fetch-vad-assets.sh`); o VAD de energia é mais sensível a ruído |

---

## Nível 3: CLI `kage-core` (sem hardware)

Use um workspace descartável para não tocar no `~/Meetings` real:
```bash
export KAGE_KOE_DATA_DIR="$HOME/kage-teste"
cargo run -p kage-core-cli -- status
cargo run -p kage-core-cli -- doctor
cargo run -p kage-core-cli -- sessions
cargo run -p kage-core-cli -- search "termo"
cargo run -p kage-core-cli -- --json status
```
Sessões aparecem aqui depois de um `kage-core record` (§2f). Sem a feature `macos-live`, o `record` só avisa que o binário foi compilado sem captura. Para apagar o teste: `rm -rf "$HOME/kage-teste"`.

---

## O que ainda não dá para testar manualmente

| Recurso | Por quê | Como está coberto |
|---|---|---|
| Modo portátil do `.app` | Ainda não existe `KageKoe.app` (Marco 1) | Testes de `paths.rs` |
| Circuit breaker / failover | Ainda não há provedores de STT na nuvem | Testes do `kage-core-router` |
