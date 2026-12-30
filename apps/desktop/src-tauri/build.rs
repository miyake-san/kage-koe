//! Compila e liga a ponte Swift `KageMacStealth` e gera as permissões dos comandos para a WebView.
//!
//! A ponte compila numa pasta própria do `OUT_DIR`, como em `kage-core-audio`: o SwiftPM reaproveita
//! o que não mudou, e o Cargo só chama este script quando um arquivo listado aqui muda.

use std::env;
use std::path::PathBuf;
use std::process::Command;

/// Os comandos de `src/ipc.rs`. Um que falte aqui, ou em `capabilities/default.json`, é negado.
const COMMANDS: &[&str] = &[
    "start_recording",
    "stop_recording",
    "add_session_bookmark",
    "list_sessions",
    "get_session_detail",
    "search_sessions",
    "save_manual_notes",
    "notes_settled",
    "panic_hide",
    "get_session_state",
    "get_runtime_permissions_status",
];

fn main() {
    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        link_stealth_bridge();
    }
    let manifest = tauri_build::AppManifest::new().commands(COMMANDS);
    tauri_build::try_build(tauri_build::Attributes::new().app_manifest(manifest))
        .expect("falha ao preparar o app Tauri");
}

fn link_stealth_bridge() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let bridge = manifest_dir
        .join("../../../native/macos-bridge")
        .canonicalize()
        .expect("native/macos-bridge ausente");
    for input in [
        "Package.swift",
        "Sources/KageMacStealth",
        "Sources/KageMacFFI",
        "include/kage_mac_stealth.h",
    ] {
        println!("cargo:rerun-if-changed={}", bridge.join(input).display());
    }

    let config = if env::var("PROFILE").as_deref() == Ok("release") {
        "release"
    } else {
        "debug"
    };
    let scratch = PathBuf::from(env::var("OUT_DIR").unwrap()).join("swift-build");
    let status = Command::new("swift")
        .args(["build", "-c", config, "--product", "KageMacStealth"])
        .arg("--package-path")
        .arg(&bridge)
        .arg("--scratch-path")
        .arg(&scratch)
        .status()
        .expect("falha ao executar `swift build` (instale as Xcode Command Line Tools)");
    assert!(
        status.success(),
        "`swift build --product KageMacStealth` falhou"
    );

    println!(
        "cargo:rustc-link-search=native={}",
        scratch.join(config).display()
    );
    println!("cargo:rustc-link-lib=static=KageMacStealth");
    for framework in ["AppKit", "CoreGraphics"] {
        println!("cargo:rustc-link-lib=framework={framework}");
    }
    // As bibliotecas do runtime Swift vêm dos `build.rs` de áudio e fala, mas o rpath não passa de
    // uma dependência para o binário. Sem `-bins`: os testes também precisam dele.
    println!("cargo:rustc-link-arg=-Wl,-rpath,/usr/lib/swift");
}
