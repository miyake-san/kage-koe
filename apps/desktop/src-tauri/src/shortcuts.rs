//! Os atalhos globais. Um que outro app já ocupou não impede os demais.

use tauri_plugin_global_shortcut::Shortcut;

use crate::menu::Action;

struct Binding {
    keys: &'static str,
    /// Como aparece no menu.
    label: &'static str,
    action: Action,
}

const BINDINGS: [Binding; 3] = [
    Binding {
        keys: "CmdOrCtrl+Shift+H",
        label: "⌘⇧H",
        action: Action::HideAll,
    },
    Binding {
        keys: "CmdOrCtrl+Shift+R",
        label: "⌘⇧R",
        action: Action::Toggle,
    },
    Binding {
        keys: "CmdOrCtrl+Shift+M",
        label: "⌘⇧M",
        action: Action::Bookmark,
    },
];

pub fn action(pressed: &Shortcut) -> Option<Action> {
    BINDINGS
        .iter()
        .find(|b| b.keys.parse::<Shortcut>().is_ok_and(|s| s == *pressed))
        .map(|b| b.action)
}

/// Registra todos e devolve o aviso para o menu com os que falharam.
pub fn register_all<E: std::fmt::Display>(
    mut register: impl FnMut(&'static str) -> Result<(), E>,
) -> Option<String> {
    let mut failed = Vec::new();
    for binding in &BINDINGS {
        if let Err(e) = register(binding.keys) {
            tracing::warn!(shortcut = binding.keys, error = %e, "atalho não registrado");
            failed.push(binding.label);
        }
    }
    (!failed.is_empty()).then(|| {
        format!(
            "Atalho indisponível, talvez usado por outro app: {}",
            failed.join(", ")
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_shortcut_has_its_action() {
        for (keys, expected) in [
            ("Cmd+Shift+R", Some(Action::Toggle)),
            ("Cmd+Shift+H", Some(Action::HideAll)),
            ("Cmd+Shift+M", Some(Action::Bookmark)),
            ("Cmd+R", None),
        ] {
            assert_eq!(action(&keys.parse().unwrap()), expected, "{keys}");
        }
    }

    #[test]
    fn a_taken_shortcut_does_not_stop_the_others() {
        let mut registered = Vec::new();
        let notice = register_all(|keys| {
            if keys.ends_with('R') {
                return Err("ocupado");
            }
            registered.push(keys);
            Ok(())
        });
        assert_eq!(registered, ["CmdOrCtrl+Shift+H", "CmdOrCtrl+Shift+M"]);
        let notice = notice.unwrap();
        assert!(
            notice.contains("⌘⇧R") && !notice.contains("⌘⇧H"),
            "{notice}"
        );

        assert_eq!(register_all(|_| Ok::<(), String>(())), None);
    }
}
