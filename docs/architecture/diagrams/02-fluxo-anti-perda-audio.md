# Diagrama 2: fluxo anti-perda do áudio (captura, disco, FLAC, STT, storage)

> Estado verificado em **2026-12-15**, sobre o commit `3b31d09`. O que não existe no código aparece marcado **(planejado)**.
> Entre `c2f35dc` e `3b31d09` (T13, T14, T17) nenhum arquivo citado nas fontes abaixo mudou (`git diff --stat` sem alterações em `kage-core-audio`, `kage-core-cli`, `kage-core-vad`, `session_store.rs`, `pipeline_jobs.rs`, `recovery.rs`), então o fluxo continua o mesmo.

## Fontes (lidas, não de memória)

| Trecho | Arquivo |
|---|---|
| Anéis SPSC e descarte por backpressure | `crates/core/kage-core-audio/src/ring.rs` |
| Worker de ingestão (ordem dos caminhos, reamostragem, preenchimento de lacunas) | `crates/core/kage-core-audio/src/ingest.rs` (`run`, `Track::process`, `route_disk`) |
| Gravador incremental `audio.wav.part` | `crates/core/kage-core-audio/src/recorder.rs` (`WavPartRecorder`) |
| Orquestrador de uma sessão (`start`, `pump`, `stop`) | `crates/core/kage-core-cli/src/recording.rs` |
| Fila de STT (uma fala por vez) | `crates/core/kage-core-stt/src/sequential.rs` |
| Escrita atômica, `finalize_session`, `ensure_flac`, `recover_on_startup` | `crates/core/kage-core-storage/src/atomic.rs`, `session_store.rs` |
| Conversão WAV para FLAC verificada | `crates/core/kage-core-storage/src/audio_codec.rs` |
| Reparo do `.part` após crash | `crates/core/kage-core-storage/src/recovery.rs` |
| Regra de negócio | `AGENTS.md` §3 (Persistência Anti-Perda) |

## 1. Gravação ao vivo (`kage-core record`)

```mermaid
flowchart TB
    subgraph CAP["Captura: thread de tempo real do backend"]
        be["AudioCaptureBackend<br/>MacProcessTapBackend (macOS)<br/>MockAudioBackend (testes)<br/>WASAPI e PipeWire: planejado"]
    end

    ring["pcm_ring: anel SPSC rtrb, um por canal<br/>512 pacotes, cerca de 5,4 s de estereo 48 kHz<br/>anel cheio: descarta e conta dropped_frames<br/>(a thread RT nunca bloqueia)"]

    subgraph ING["AudioIngestWorker: thread kage-audio-ingest"]
        pkt["por pacote: watchdog de silencio TCC<br/>downmix para mono<br/>preenche lacunas de relogio com silencio"]
        rs["dois reamostradores independentes"]
        disk["Caminho do DISCO<br/>48 kHz por trilha<br/>DualTrackAligner: estereo mic, sistema"]
        ana["Caminho de ANALISE<br/>16 kHz mono por canal fisico"]
    end

    part[("audio.wav.part<br/>PCM 16-bit, cabecalho RIFF reescrito a cada flush")]

    subgraph STT["Analise: falha aqui nunca para a gravacao"]
        vad["SegmentingSink: VAD por canal (SpeechSegmenter)<br/>roda na propria thread de ingestao"]
        seq["SequentialRecognizer<br/>worker proprio, uma fala por vez, ao vivo quando livre"]
        pump["ActiveRecording.pump, chamado periodicamente pelo CLI<br/>(a cada 150 ms durante o encerramento)<br/>so frases finais"]
    end

    db[("SQLite: transcript_segments<br/>append_segments, em transacao")]
    bus["EventBus: TranscriptSegmentReady"]

    be -->|"PcmPacket"| ring
    ring --> pkt
    pkt --> rs
    rs --> disk
    rs --> ana
    disk -->|"write_interleaved<br/>buffer ate 1 s, flush 1 s, fsync 5 s"| part
    ana --> vad
    vad --> seq
    seq --> pump
    pump --> db
    pump --> bus
```

### Garantias reais (e seus limites)

| Garantia | Como o código a cumpre | Limite honesto |
|---|---|---|
| O arquivo de áudio existe antes do primeiro pacote. | `AudioIngestWorker::spawn` cria `audio.wav.part` (`create_new`, `sync_all`) antes de iniciar a thread. `recording::start` cria a sessão (`metadata.json` com status `recording` e linha no índice) antes de ligar a captura. | nenhum |
| Um crash perde no máximo cerca de 1 s. | `WavPartRecorder` reescreve o cabeçalho RIFF a cada `flush_interval` (1 s) e chama `sync_data` a cada `fsync_interval` (5 s). O `.part` continua um WAV válido até o último flush. Teste: `crash_leaves_part_valid_up_to_last_flush`. | Entre dois `fsync` o sistema operacional pode reordenar escritas; o que está garantido em mídia é o último `sync_data` (até 5 s), e o cabeçalho cobre o último flush (até 1 s). |
| Uma falha da análise não derruba a gravação. | Erro do VAD só incrementa `vad_errors`; o `SequentialRecognizer` roda em worker próprio; falha do provedor vira `[erro ...]` em `provider_errors`. O comentário de `ingest.rs` fixa a regra: falha do sink nunca interrompe o disco. | O VAD (`SegmentingSink::on_audio`) roda **na própria thread de ingestão**, na mesma iteração do laço do disco. Um VAD lento atrasa a escrita; o anel de 5,4 s absorve o atraso, e acima disso o descarte por backpressure aparece em `dropped_frames`. |
| O áudio vai para o disco antes do STT. | O arquivo `.part` é criado antes de qualquer pacote e o caminho de disco é alimentado a cada pacote. | **Ordem exata na iteração:** `route_disk` (entrega o áudio de disco ao alinhador), depois `emit_analysis` (VAD e STT) e só no fim `recorder.write_interleaved`. Ou seja, o STT pode ver uma amostra poucos milissegundos antes de ela chegar ao buffer do gravador. A garantia de AGENTS.md §3 vale como "o áudio entra no `.part` no mesmo laço, com janela de perda de até 1 s", não como "o byte já está em mídia antes de o STT recebê-lo". Vale conferir se esse é o sentido pretendido pela regra. |
| A captura nunca bloqueia. | `push_interleaved` do anel é RT-safe; com o anel cheio, descarta e conta em `dropped_frames` (reportado em `IngestReport`). | Descarte por backpressure perde áudio **antes** do disco. É o preço de nunca bloquear o callback; o contador existe para tornar isso visível. |
| Trocar de dispositivo (48 kHz para 44,1 kHz) não corrompe a trilha. | O pacote carrega `sample_rate_hz`; ao mudar, o worker esvazia e recria os reamostradores. | nenhum |

## 2. Encerramento: do `.part` ao FLAC verificado e ao índice

```mermaid
flowchart TB
    stop["ActiveRecording.stop"]
    s1["1. backend.stop, depois worker.stop<br/>(anéis já completos)"]
    fin["WavPartRecorder.finish:<br/>flush final, sync_all,<br/>rename audio.wav.part para audio.wav,<br/>fsync do diretorio (unix)"]
    s2["2. SequentialRecognizer.finish<br/>termina as falas pendentes<br/>pump continua gravando as frases"]
    s3["3. SessionStore.finalize_session"]

    t1["transcript.txt e transcript.json<br/>atomic_write_bytes: tmp, sync_all, rename, fsync do diretorio"]
    flac["ensure_flac (spawn_blocking):<br/>converte WAV em FLAC num temporario,<br/>rename para audio.flac,<br/>decodifica e compara amostra a amostra,<br/>so entao apaga audio.wav"]
    keep["FLAC nao confere ou conversao falhou:<br/>audio.wav e mantido<br/>(audio_conversion_error nos avisos)"]
    meta["metadata.json atomico:<br/>status completed, ended_at, audio"]
    tx[("transacao unica no SQLite:<br/>upsert da sessao, transcript_text,<br/>e job summarize_session em pipeline_jobs (outbox)")]
    ev["EventBus: SessionCompleted<br/>(publicado depois do commit)"]

    stop --> s1 --> fin --> s2 --> s3
    s3 --> t1 --> flac --> meta --> tx --> ev
    flac -.->|"falha"| keep
    keep --> meta
```

Pontos conferidos no código:

- `ensure_flac` é idempotente e seguro contra crash em qualquer ponto: só WAV converte; WAV mais FLAC reverifica e apaga o WAV; FLAC que não confere é descartado e o WAV permanece (testes `finalize_converts_wav_to_verified_flac`, `crash_between_flac_rename_and_wav_delete_is_completed_safely`, `mismatched_flac_is_discarded_and_rebuilt_from_wav`).
- O job `summarize_session` entra em `pipeline_jobs` **dentro da mesma transação** que grava a sessão como `completed`, antes de qualquer `SessionCompleted` ser publicado (teste `finalize_enqueues_summarize_outbox_on_same_transaction`). Detalhes da fila no [diagrama 3](03-filas-de-jobs.md).
- `Drop` de `ActiveRecording` (erro ou pânico antes do `stop`) para a captura e fecha o `audio.wav`; a sessão fica para o `doctor`.
- Se o backend falhar ao iniciar, a sessão é finalizada no índice para não ficar "gravando".

## 3. Recuperação após `SIGKILL` ou queda de energia

```mermaid
flowchart TB
    crash["Processo morto no meio da gravacao<br/>restam: audio.wav.part, metadata.json status recording,<br/>segmentos finais ja no SQLite"]
    doctor["kage-core doctor<br/>chama SessionStore.recover_on_startup"]
    tmp["remove temporarios orfaos<br/>(arquivos com .tmp. no nome)"]
    recent{"audio.wav.part modificado<br/>ha menos de 30 s?"}
    skip["ignora: gravacao ativa de outro processo<br/>(skipped_active_parts)"]
    repair["repair_wav_in_place:<br/>recalcula tamanhos RIFF e data,<br/>alinha ao block_align"]
    rename["rename audio.wav.part para audio.wav"]
    unrec["nao recuperavel: mantido intacto<br/>(unrecoverable_parts)"]
    reidx["reindexa a pasta se a sessao<br/>nao esta no SQLite (reindex_orphan)"]
    fin["finalize_inner com status Recovered:<br/>duracao = duracao do audio recuperado,<br/>transcript.* a partir do SQLite,<br/>ensure_flac, metadata.json"]
    jobs["requeue_stale_jobs:<br/>router_jobs in_progress e pipeline_jobs running<br/>com lease vencido voltam para pending"]

    crash --> doctor --> tmp --> recent
    recent -->|"sim"| skip
    recent -->|"nao"| repair
    repair -->|"ok"| rename --> reidx --> fin
    repair -->|"erro"| unrec
    fin --> jobs
    skip --> jobs
```

- Teste de ponta a ponta no storage: `recovers_crashed_recording_and_repairs_audio`. Validado em hardware na rodada 13 (`SIGKILL` + `doctor`, 49,184 s recuperados de 00:49).
- Uma sessão `Recovered` **não** gera o job `summarize_session` (a outbox só roda para `completed`).
- No código atual, quem chama `recover_on_startup` é o comando `kage-core doctor`. Chamá-lo automaticamente na abertura do app é **planejado** (depende do `apps/desktop`).

## 4. Caminho em lote: `kage-core transcribe <arquivo>`

O áudio já está em disco por definição (é o arquivo de entrada). O fluxo, em `crates/core/kage-core-cli/src/transcription.rs`:

```mermaid
flowchart LR
    f["arquivo .wav ou .flac<br/>(ja em disco)"] --> dec["decodifica, separa canais<br/>(esq = LocalMic, dir = SystemAudio)"]
    dec --> rs16["reamostra para 16 kHz<br/>so para VAD e STT"]
    rs16 --> vad["VAD por canal"] --> stt["provedor de STT injetado"]
    stt --> sess["sessao nova completa<br/>(segmentos no SQLite, transcript.*, FLAC)"]
```

O áudio salvo na nova sessão mantém a taxa original; só VAD e STT usam 16 kHz.
