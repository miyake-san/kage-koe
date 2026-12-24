//! Embute `macos/Info.plist` como seção Mach-O `__TEXT,__info_plist` no `kage-core` e nos
//! exemplos (RFC 06 §3.4): sem as descrições de uso, o macOS encerra uma CLI que pede acesso a
//! microfone, áudio do sistema ou reconhecimento de fala.

use std::env;
use std::path::PathBuf;

fn main() {
    let plist = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap()).join("macos/Info.plist");
    println!("cargo:rerun-if-changed={}", plist.display());
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos") {
        return;
    }
    let arg = format!("-Wl,-sectcreate,__TEXT,__info_plist,{}", plist.display());
    println!("cargo:rustc-link-arg-bins={arg}");
    println!("cargo:rustc-link-arg-examples={arg}");
    println!("cargo:rustc-link-arg-bins=-Wl,-rpath,/usr/lib/swift");
    println!("cargo:rustc-link-arg-examples=-Wl,-rpath,/usr/lib/swift");
}
