# Prompt RFC 02 — Transcrição Híbrida (Apple Speech + Open Source + APIs), Diarização e Model Router

Você é um Engenheiro Principal de IA Aplicada e Sistemas Distribuídos em Rust.
Contexto arquitetural fixado (`kage-koe`):
- Aplicativo pessoal em Rust + Tauri v2 (prioridade macOS), local-first, arquitetura hexagonal com baixo acoplamento.
- `kage-core-stt`, `kage-core-diarization` e `kage-core-router` fazem parte do Core Reutilizável (compilam e rodam de forma independente como biblioteca Rust e CLI headless, consumindo chunks do `kage-core-audio` e publicando eventos no `kage-core-bus`).

Crie uma Especificação Técnica (RFC) ultra-densa para `kage-core-stt`, `kage-core-diarization` e `kage-core-router` cobrindo:
1. Integração nativa do Apple Speech no macOS: `SpeechAnalyzer` / `SpeechTranscriber` (macOS 26+) com fallback para `SFSpeechRecognizer` on-device (macOS 14–15), incluindo ponte Swift ↔ Rust, checagem de idiomas suportados e streaming de hipóteses parciais vs finais.
2. Motores open source locais executados em workers isolados (para devolver 100% da RAM ao SO após o uso): `whisper-rs` (`whisper.cpp` com CoreML/Metal/CUDA/Vulkan) e NVIDIA Parakeet (`sherpa-rs` / `ort` ONNX), com gerenciador de download e verificação SHA-256.
3. Diarização híbrida: separação física de canais (Mic = Eu vs Sistema = Remoto) + embeddings acústicos (`pyannote`/ONNX) + banco local de *voiceprints* persistentes entre reuniões (inspiração clean-room no Biscotti) e injeção de vocabulário customizado (*hotwords*).
4. Model Router unificado (reutilizável tanto por `kage-core-stt` quanto por `kage-mod-summarizer` para LLMs): traits Rust, roteamento por idioma/privacidade/latência, Circuit Breaker (`Closed`/`Open`/`Half-Open`), taxonomia de códigos HTTP/erro para failover imediato vs retry exponencial com jitter, e fila durável em SQLite garantindo zero perda de áudio/transcrição mesmo offline.
5. Inclua diagramas de fluxo, schemas TOML/JSON de configuração do Router e interfaces/traits Rust de produção.
