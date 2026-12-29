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

# Formatação e lint do app (fora do workspace; só macOS)
lint-desktop:
    cargo fmt --manifest-path apps/desktop/src-tauri/Cargo.toml -- --check
    cargo clippy --locked --manifest-path apps/desktop/src-tauri/Cargo.toml --all-targets -- -D warnings

# Compila e testa o app, sem abri-lo (só macOS)
test-desktop:
    cargo build --locked --manifest-path apps/desktop/src-tauri/Cargo.toml
    cargo test --locked --manifest-path apps/desktop/src-tauri/Cargo.toml

# Formatação e lint Rust
lint:
    cargo fmt --all -- --check
    cargo clippy --workspace --all-targets -- -D warnings

# Setup único do certificado local self-signed no macOS (TCC permanente, $0)
setup-macos-codesign:
    ./scripts/setup-macos-codesign.sh

# Instalação idempotente do app no macOS (com permissão de admin em /Applications)
install-macos app="apps/desktop/src-tauri/target/release/bundle/macos/KageKoe.app":
    ./scripts/install-macos.sh "{{app}}"

# Testa os scripts de assinatura e instalação sem tocar no Keychain nem em /Applications
test-scripts:
    /bin/bash scripts/tests/run.sh
