# Como testar o kage-koe (estado de 2026-12-06)

Há três níveis de teste. Os níveis 1 e 3 rodam em qualquer lugar; o nível 2 usa o microfone e o áudio do Mac, então **precisa rodar no seu terminal** (dispara pedidos de permissão do macOS na primeira vez e não funciona dentro de um agente).

## Onde rodar

Abra o Terminal na pasta do repositório (a mesma onde você já rodou os probes):

```bash
cd /Users/miyake-san/orca/workspaces/kage-koe/dogfish
git pull
```

Se preferir o checkout principal (`/Volumes/miyake-san-data/projects/kage-koe`), faça `git switch miyake-san/chore-rust-workspace-setup` e `git pull` lá. Todos os comandos abaixo partem da raiz do repositório.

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

### Se algo der errado

| Sintoma | O que fazer |
|---|---|
| `⚠ … silêncio absoluto no áudio do sistema` | Ajustes › Privacidade e Segurança › **Gravação de Áudio do Sistema**: libere o Terminal, ou toque algum áudio durante o teste |
| Microfone com `0` frames ou `-6` | Ajustes › Privacidade e Segurança › **Microfone**: libere o Terminal; rode de novo com `BuiltInMicrophoneDevice` |
| `microfone não encontrado` | O UID mudou ou o dispositivo foi desconectado; pegue o UID na lista do início |
| Erro `-3` / `-4` / `-5` | Falha ao criar o tap / o aggregate / iniciar o I/O: me mande o log completo |
| `✗ Falha na conversão FLAC` | Me mande a mensagem; o WAV continua intacto |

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
Hoje o workspace fica vazio: o comando `record` (que cria sessões de verdade) chega na fatia 4. Para apagar o teste: `rm -rf "$HOME/kage-teste"`.

---

## O que ainda não dá para testar manualmente

| Recurso | Por quê | Como está coberto |
|---|---|---|
| Conversão FLAC dentro de uma sessão (`finalize`) e recuperação após crash | Ainda não há `kage-core record` | Testes automáticos do storage (nível 1); o `record_probe` usa a mesma rotina de conversão |
| Modo portátil do `.app` | Ainda não existe `KageKoe.app` (Marco 1) | Testes de `paths.rs` |
| Circuit breaker / failover | Ainda não há provedores de STT na nuvem | Testes do `kage-core-router` |
