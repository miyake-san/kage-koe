//! Embute `macos/Info.plist` no `kage` como seção Mach-O `__TEXT,__info_plist`.

use std::env;
use std::path::PathBuf;

fn main() {
    let plist = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap()).join("macos/Info.plist");
    println!("cargo:rerun-if-changed={}", plist.display());
    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        println!(
            "cargo:rustc-link-arg-bins=-Wl,-sectcreate,__TEXT,__info_plist,{}",
            plist.display()
        );
    }
}
