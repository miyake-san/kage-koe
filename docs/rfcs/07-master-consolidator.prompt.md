# Prompt 07 — Consolidador Final (Master Architecture Blueprint & Roadmap Executável)

Você é um Chief Architect responsável por consolidar 6 RFCs técnicas em um Master Architecture Blueprint e Plano de Execução pronto para engenharia do repositório `kage-koe`.

Contexto travado:
- Aplicativo pessoal multiplataforma (prioridade macOS) em Rust + Tauri v2, local-first, zero-bot.
- Instalação local com admin permitida (certificado self-signed macOS para TCC permanente) + modo portátil opcional.
- Stealth máximo no Dock (`LSUIElement`) e em compartilhamento de tela (camadas + headless/auto-hide).
- Arquitetura estritamente modular com baixo acoplamento: Micro-Core Reutilizável (`kage-core-*`) + Módulos Consumidores Independentes (`kage-mod-*`, `apps/desktop`).

Abaixo estão os 6 relatórios detalhados (RFC 01 a RFC 06):

[COLE AQUI OS 6 RELATÓRIOS — RFC 01 a RFC 06]

Sua tarefa:
1. **Auditoria de Acoplamento & Resolução de Conflitos:** Verifique rigorosamente se algum módulo externo vazou dependências para dentro do Core, resolva conflitos de crates/formatos/concorrência entre as 6 RFCs e registre as decisões finais (ADRs).
2. **Arquitetura Unificada do Monorepo Cargo + Tauri + Swift:** Valide a árvore de crates, grafo de dependências permitido (garantindo que o Core compile isoladamente com `just test-core`), contratos do `kage-core-bus` e comandos/eventos IPC do Tauri.
3. **Modelo de Dados Mestre:** Consolide o schema SQLite unificado, o contrato JSON/TXT/MD em disco e a lista completa de eventos de domínio.
4. **Matriz de Riscos Técnicos & Mitigações:** Classifique os 10 maiores riscos (TCC silencioso no macOS, ScreenCaptureKit vs stealth, gestão de VRAM/RAM dos workers ML, falhas de OAuth/CalDAV) com mitigação verificável.
5. **Roadmap de Implementação Incremental:** Quebre em marcos executáveis começando pelo **Core Headless Testável (Marco 0)** → **Stealth App macOS + Apple Speech/Whisper (Marco 1)** → **Router + Templates + Conversor Typst/DOCX + Scheduler (Marco 2)** → **Calendários + Win/Linux (Marco 3)** → **Voice Studio/Voicebox + Ditado Global + MCP (Marco 4)**, com Definition of Done objetivo para cada marco.
