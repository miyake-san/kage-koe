# Prompt RFC 03 — Voice Studio (Recursos do Voicebox: Clonagem, Voice Design, TTS e Histórias)

Você é um Arquiteto de Software especialista em sistemas híbridos Rust + ML de áudio (TTS / Voice Cloning).
Contexto arquitetural fixado (`kage-koe`):
- Aplicativo pessoal em Rust + Tauri v2 (prioridade macOS) com Core Reutilizável (`kage-core-audio`, `kage-core-stt`, `kage-core-storage`, `kage-core-bus`).
- `kage-mod-voice-studio` é um módulo consumidor **desacoplado** que traz os recursos do `jamiepine/voicebox` (clonagem ~10s, Voice Design por texto, Qwen3-TTS/Kokoro/Chatterbox/OmniVoice/TADA, timeline multi-track para histórias/audiobooks M4B/MP3) sem poluir nem engordar o Core.

Crie uma Especificação Técnica (RFC) ultra-densa para `kage-mod-voice-studio` e `kage-mod-dictation` cobrindo:
1. Arquitetura em 3 camadas plugáveis: (A) TTS leve embutido em Rust+ONNX (`kokoro-onnx`/`sherpa-onnx` sem Python), (B) Sidecar local sob demanda (ambiente Python/MLX/CUDA isolado via `uv` com auto-shutdown por ociosidade para liberar RAM/VRAM), e (C) Bridge para instância remota do Voicebox ou APIs cloud via `kage-core-router`.
2. Integração limpa com o Core: como a clonagem *zero-shot* reutiliza `kage-core-stt` para auto-transcrever a amostra de 10s, como o "Meeting-to-Podcast" consome `summary.md` via `kage-core-storage`/`kage-core-bus`, e como `kage-mod-dictation` reutiliza `kage-core-audio` + `kage-core-stt` via atalho global.
3. Contrato da API local (OpenAI-compatible `/v1/audio/speech` + endpoints de perfis, clone e Voice Design) e exposição via `kage-mod-mcp` (servidor MCP).
4. Modelo de dados e arquitetura do Editor Timeline Multi-Track para criação de Histórias, Roteiros multi-personagem e Audiobooks com capítulos (MP3/M4B).
5. Requisitos de hardware (Apple Silicon MLX vs CUDA/CPU), consumo de disco/VRAM por engine e fluxo de ativação sob demanda.
