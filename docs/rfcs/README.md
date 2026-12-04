# RFC Prompts — Fase 2 (Deep-Dive Modular)

Estes prompts estão calibrados com todas as premissas travadas no [Relatório Mestre de Arquitetura](../architecture/00-master-architecture-report.md) e nos [ADRs](../adrs/).

## Ordem Recomendada de Execução
1. [`01-audio-stealth.prompt.md`](01-audio-stealth.prompt.md) — Core: Captura de Áudio (Process Tap / WASAPI / PipeWire) + Stealth Máximo (Dock + Tela)
2. [`02-stt-diarization-router.prompt.md`](02-stt-diarization-router.prompt.md) — Core: Apple Speech + Whisper/Parakeet + Diarização/Voiceprints + Model Router com Failover
3. [`03-voice-studio-voicebox.prompt.md`](03-voice-studio-voicebox.prompt.md) — Módulo: Voice Studio (Voicebox: Clonagem, Voice Design, TTS 3 camadas, Histórias) + Ditado Global
4. [`04-storage-templates-converter-scheduler.prompt.md`](04-storage-templates-converter-scheduler.prompt.md) — Core Storage + Módulos: Templates MiniJinja, Conversor MD→PDF(Typst)/DOCX e Agendador
5. [`05-calendar-integrations.prompt.md`](05-calendar-integrations.prompt.md) — Módulo: EventKit, Google, Outlook, iCloud CalDAV e iCal (`.ics`)
6. [`06-build-packaging-security.prompt.md`](06-build-packaging-security.prompt.md) — Build, Certificado Self-Signed TCC, Setup Admin/Portátil e Segurança Local
7. [`07-master-consolidator.prompt.md`](07-master-consolidator.prompt.md) — **Consolidador Final:** unifica os 6 relatórios em um Master Blueprint & Backlog Executável
