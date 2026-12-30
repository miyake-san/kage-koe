//! A configuração que protege o app não pode afrouxar sem um teste reclamar.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use serde_json::Value;

const BUILD: &str = include_str!("../build.rs");
const IPC: &str = include_str!("ipc.rs");
const MAIN: &str = include_str!("main.rs");
const INFO_PLIST: &str = include_str!("../Info.plist");

fn conf() -> Value {
    serde_json::from_str(include_str!("../tauri.conf.json")).unwrap()
}

/// Os comandos declarados em `build.rs`.
fn commands() -> BTreeSet<&'static str> {
    let list = BUILD.split("COMMANDS: &[&str] = &[").nth(1).unwrap();
    let list = list.split("];").next().unwrap();
    list.split('"').skip(1).step_by(2).collect()
}

#[test]
fn the_interface_can_only_call_our_commands_and_listen() {
    let capability: Value =
        serde_json::from_str(include_str!("../capabilities/default.json")).unwrap();
    let granted: BTreeSet<String> = capability["permissions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p.as_str().unwrap().to_string())
        .collect();
    let mut expected: BTreeSet<String> = commands()
        .iter()
        .map(|c| format!("allow-{}", c.replace('_', "-")))
        .collect();
    expected.extend(["core:event:allow-listen", "core:event:allow-unlisten"].map(String::from));
    assert_eq!(granted, expected);
    assert_eq!(capability["windows"], serde_json::json!(["main"]));
    assert!(capability.get("remote").is_none());
}

#[test]
fn every_command_is_declared_and_registered() {
    let commands = commands();
    assert_eq!(IPC.matches("#[tauri::command(").count(), commands.len());
    for command in commands {
        assert!(IPC.contains(&format!("fn {command}(")), "{command}");
        assert!(MAIN.contains(&format!("ipc::{command},")), "{command}");
    }
}

#[test]
fn the_csp_only_opens_the_ipc_and_the_released_audio() {
    let conf = conf();
    let security = &conf["app"]["security"];
    let csp = security["csp"].as_str().unwrap();
    let directives: Vec<&str> = csp.split(';').map(str::trim).collect();
    for expected in [
        "default-src 'self'",
        "script-src 'self'",
        "connect-src ipc: http://ipc.localhost",
        "object-src 'none'",
        "base-uri 'self'",
    ] {
        assert!(directives.contains(&expected), "{expected}: {csp}");
    }
    for forbidden in ["127.0.0.1", "*", "https:", "unsafe-eval", "blob:"] {
        assert!(!csp.contains(forbidden), "{forbidden}: {csp}");
    }
    // Vazio: cada áudio é liberado em execução, por `get_session_detail`.
    assert_eq!(security["assetProtocol"]["scope"], serde_json::json!([]));
}

#[test]
fn the_window_starts_hidden_and_protected() {
    let conf = conf();
    let windows = conf["app"]["windows"].as_array().unwrap();
    assert_eq!(windows.len(), 1);
    assert_eq!(windows[0]["label"], crate::stealth::MAIN_WINDOW);
    assert_eq!(windows[0]["visible"], false);
    assert_eq!(windows[0]["contentProtected"], true);
    // Minimizada, ela deixaria uma miniatura no Dock.
    assert_eq!(windows[0]["minimizable"], false);
}

#[test]
fn the_window_cannot_leave_the_interface() {
    assert!(MAIN.contains(".plugin(navigation::plugin())"));
    let conf = conf();
    let window = &conf["app"]["windows"][0];
    assert_eq!(
        window["onNewWindow"],
        serde_json::json!({ "action": "deny" })
    );
    // Desligado, o WebKit abriria um arquivo solto na janela.
    assert_eq!(window["dragDropEnabled"], true);
    // Só o build da interface: nada de servidor de desenvolvimento.
    assert_eq!(
        conf["build"],
        serde_json::json!({ "frontendDist": "../ui/dist" })
    );
}

/// Lê o `ui/dist` do disco, de onde o Tauri tira o que embute ao compilar. Não abre o binário: um
/// `dist` refeito depois da compilação seria conferido no lugar do embutido.
#[test]
fn the_built_interface_fits_the_csp_and_has_no_fake_data() {
    let dist = Path::new(env!("CARGO_MANIFEST_DIR")).join("../ui/dist");
    let html = fs::read_to_string(dist.join("index.html")).unwrap();
    for tag in html.split('<').filter(|tag| tag.starts_with("script")) {
        assert!(tag.contains(" src=\"/assets/"), "script embutido: <{tag}");
    }
    for forbidden in ["<style", " style=", " onload=", "http:", "https:", "data:"] {
        assert!(!html.contains(forbidden), "{forbidden}: {html}");
    }

    let mut pages = Vec::new();
    for entry in fs::read_dir(&dist).unwrap() {
        pages.push(entry.unwrap().file_name().into_string().unwrap());
    }
    pages.sort();
    assert_eq!(pages, ["assets", "index.html"]);
    for entry in fs::read_dir(dist.join("assets")).unwrap() {
        let path = entry.unwrap().path();
        let name = path.display();
        assert!(!name.to_string().ends_with(".map"), "{name}");
        let text = fs::read_to_string(&path).unwrap();
        for forbidden in ["KAGE_DEV_FAKE", "localStorage", "@vite/client", "@import"] {
            assert!(!text.contains(forbidden), "{forbidden}: {name}");
        }
    }
}

/// O bundle depende das duas: sem a primeira, o Tauri se considera em desenvolvimento; sem a
/// segunda, o app aceitaria uma ONNX Runtime de fora e daria a ela a permissão do microfone.
#[test]
fn the_bundle_is_a_production_build_locked_to_its_own_library() {
    let manifest = include_str!("../Cargo.toml");
    let feature = r#"bundle = ["tauri/custom-protocol", "kage-core-cli/bundle"]"#;
    assert!(manifest.lines().any(|line| line == feature));
    let script = include_str!("../../../../scripts/build-macos.sh");
    assert!(script.contains("--features bundle\n"));
    assert!(script.contains("--features macos-live,bundle,model-download\n"));
}

#[test]
fn macos_may_not_kill_the_app_without_asking() {
    let compact: String = INFO_PLIST.split_whitespace().collect();
    for key in [
        "NSSupportsAutomaticTermination",
        "NSSupportsSuddenTermination",
    ] {
        assert!(
            compact.contains(&format!("<key>{key}</key><false/>")),
            "{key}"
        );
    }
    assert!(!compact.contains("NSCalendars"));
}
