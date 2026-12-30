set shell := ["bash", "-euo", "pipefail", "-c"]

# Lista tarefas disponíveis
default:
    @just --list

# Testa exclusivamente o Anel Interno (Core) para validar baixo acoplamento
test-core:
    cargo test -p kage-core-bus -p kage-core-audio -p kage-core-vad -p kage-core-router -p kage-core-stt -p kage-core-diarization -p kage-core-storage -p kage-core-cli

# Prova a fronteira hexagonal: Core sem Anel Externo, rusqlite só no storage, kage-core sem AppKit/EventKit
verify-boundaries:
    cargo build -q -p kage-core-cli
    ./scripts/verify-boundaries.sh

# Verifica compilação de todo o workspace Rust
check:
    cargo check --workspace

# Executa todos os testes do workspace
test:
    cargo test --workspace

# Compila a ponte Swift do macOS (KageMacFFI + 4 produtos estáticos, ADR-0004)
check-swift:
    swift build --package-path native/macos-bridge

# Testa a ponte Swift do macOS
test-swift:
    swift test --package-path native/macos-bridge

# Instala as dependências da interface, exatamente as do package-lock.json
[private]
ui-deps:
    npm ci --prefix apps/desktop/ui

# Confere os tipos da interface
lint-ui: ui-deps
    npm run lint --prefix apps/desktop/ui

# Testa a interface, sem navegador
test-ui: ui-deps
    npm test --prefix apps/desktop/ui

# Gera a interface em apps/desktop/ui/dist; o app a embute ao compilar
build-ui: ui-deps
    npm run build --prefix apps/desktop/ui

# Formatação e lint do app (fora do workspace; só macOS)
lint-desktop: build-ui
    cargo fmt --manifest-path apps/desktop/src-tauri/Cargo.toml -- --check
    cargo clippy --locked --manifest-path apps/desktop/src-tauri/Cargo.toml --all-targets -- -D warnings

# Compila e testa o app, sem abri-lo (só macOS)
test-desktop: build-ui
    cargo build --locked --manifest-path apps/desktop/src-tauri/Cargo.toml
    cargo test --locked --manifest-path apps/desktop/src-tauri/Cargo.toml

# Formatação e lint Rust
lint:
    cargo fmt --all -- --check
    cargo clippy --workspace --all-targets -- -D warnings

# Setup único do certificado local self-signed no macOS (TCC permanente, $0)
setup-macos-codesign:
    ./scripts/setup-macos-codesign.sh

# Monta o KageKoe.app; `workspace` é onde o fetch-vad-assets.sh deixou o Silero e a ONNX Runtime
build-macos workspace="":
    ./scripts/build-macos.sh "{{workspace}}"

# Prova o bundle montado numa cópia com assinatura ad hoc, sem Keychain e sem abrir o app
test-bundle app="apps/desktop/src-tauri/target/release/bundle/macos/KageKoe.app":
    /bin/bash scripts/tests/bundle.sh "{{app}}"

# Instalação idempotente do app no macOS (com permissão de admin em /Applications)
install-macos app="apps/desktop/src-tauri/target/release/bundle/macos/KageKoe.app":
    ./scripts/install-macos.sh "{{app}}"

# Testa os scripts de montagem, assinatura e instalação sem tocar no Keychain nem em /Applications
test-scripts:
    /bin/bash scripts/tests/run.sh
