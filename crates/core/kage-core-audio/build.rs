//! Compila e linka a ponte Swift `KageMacAudio` (native/macos-bridge) quando a feature
//! `macos-process-tap` está ativa em alvo macOS. Sem a feature (padrão), o crate compila em
//! qualquer SO sem toolchain Swift, e `cargo test -p 'kage-core-*'` continua isolado.

use std::env;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let feature_on = env::var_os("CARGO_FEATURE_MACOS_PROCESS_TAP").is_some();
    let is_macos = env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos");
    if !(feature_on && is_macos) {
        return;
    }

    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let bridge = manifest_dir
        .join("../../../native/macos-bridge")
        .canonicalize()
        .expect("native/macos-bridge ausente");
    println!(
        "cargo:rerun-if-changed={}",
        bridge.join("Package.swift").display()
    );
    println!(
        "cargo:rerun-if-changed={}",
        bridge.join("Sources").display()
    );

    let config = if env::var("PROFILE").as_deref() == Ok("release") {
        "release"
    } else {
        "debug"
    };
    let scratch = PathBuf::from(env::var("OUT_DIR").unwrap()).join("swift-build");
    let status = Command::new("swift")
        .args([
            "build",
            "-c",
            config,
            "--product",
            "KageMacAudio",
            "--package-path",
        ])
        .arg(&bridge)
        .arg("--scratch-path")
        .arg(&scratch)
        .status()
        .expect("falha ao executar `swift build` (instale as Xcode Command Line Tools)");
    assert!(
        status.success(),
        "`swift build --product KageMacAudio` falhou"
    );

    println!(
        "cargo:rustc-link-search=native={}",
        scratch.join(config).display()
    );
    println!("cargo:rustc-link-lib=static=KageMacAudio");

    // Runtime Swift: bibliotecas de compatibilidade do toolchain + .tbd do SDK; em execução o
    // runtime vem do próprio macOS (/usr/lib/swift).
    if let Some(toolchain_lib) = command_output("xcrun", &["--find", "swift"])
        .map(PathBuf::from)
        .and_then(|swift| {
            swift
                .parent()?
                .parent()
                .map(|usr| usr.join("lib/swift/macosx"))
        })
    {
        println!("cargo:rustc-link-search=native={}", toolchain_lib.display());
    }
    if let Some(sdk) = command_output("xcrun", &["--show-sdk-path"]) {
        println!("cargo:rustc-link-search=native={sdk}/usr/lib/swift");
    }
    println!("cargo:rustc-link-arg=-Wl,-rpath,/usr/lib/swift");
    for framework in ["Foundation", "CoreAudio", "AudioToolbox", "AVFoundation"] {
        println!("cargo:rustc-link-lib=framework={framework}");
    }
}

fn command_output(cmd: &str, args: &[&str]) -> Option<String> {
    let out = Command::new(cmd).args(args).output().ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}
