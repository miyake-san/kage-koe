//! O ícone e os menus de verdade. Só a thread principal chama este módulo.

use std::sync::{Mutex, PoisonError};

use tauri::image::Image;
use tauri::menu::{Menu, MenuBuilder, MenuItem, MenuItemBuilder, SubmenuBuilder};
use tauri::tray::{TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager, Wry};

use crate::desktop;
use crate::menu::{changed_items, Action, Entry};

const TRAY_ID: &str = "main";
/// 18 pt em tela Retina.
const ICON_SIZE: u32 = 36;

/// Um anel meio cheio: não lembra gravação nem microfone. Só a opacidade importa, porque o macOS
/// pinta um ícone *template* da cor da barra. Não recebe o estado de propósito.
fn icon() -> Image<'static> {
    let mut rgba = Vec::with_capacity((ICON_SIZE * ICON_SIZE * 4) as usize);
    let center = ICON_SIZE as f32 / 2.0;
    let coverage = |distance: f32| (0.5 - distance).clamp(0.0, 1.0);
    for y in 0..ICON_SIZE {
        for x in 0..ICON_SIZE {
            let (dx, dy) = (x as f32 + 0.5 - center, y as f32 + 0.5 - center);
            let radius = dx.hypot(dy);
            let ring = coverage((radius - 12.5).abs() - 1.5);
            let half = coverage(radius - 12.5).min(coverage(dx));
            rgba.extend([0, 0, 0, (ring.max(half) * 255.0).round() as u8]);
        }
    }
    Image::new_owned(rgba, ICON_SIZE, ICON_SIZE)
}

/// O menu na barra: cada linha e o item dela (separador não tem).
#[derive(Default)]
struct Shown {
    entries: Vec<Entry>,
    items: Vec<Option<MenuItem<Wry>>>,
}

type ShownMenu = Mutex<Shown>;

pub fn create(app: &AppHandle, entries: &[Entry]) -> tauri::Result<()> {
    let (menu, shown) = build(app, entries)?;
    app.manage(ShownMenu::new(shown));
    TrayIconBuilder::with_id(TRAY_ID)
        .icon_templated(icon())
        .menu(&menu)
        .show_menu_on_left_click(true)
        .on_tray_icon_event(|tray, event| {
            // O usuário pode ter mudado uma permissão nos Ajustes: consulta antes de o menu abrir.
            if matches!(event, TrayIconEvent::Enter { .. }) {
                desktop::refresh_permissions(tray.app_handle());
            }
        })
        .build(app)?;
    Ok(())
}

/// Atualiza os itens no lugar, com o menu aberto ou não. Só troca o menu, o que fecha o aberto, se a
/// estrutura mudou. O ícone não muda.
pub fn update(app: &AppHandle, entries: &[Entry]) -> tauri::Result<()> {
    let (Some(tray), Some(state)) = (app.tray_by_id(TRAY_ID), app.try_state::<ShownMenu>()) else {
        return Ok(());
    };
    let take = |new| {
        let mut shown = state.lock().unwrap_or_else(PoisonError::into_inner);
        std::mem::replace(&mut *shown, new)
    };
    // Tirado da trava, que não pode ficar presa ao chamar o AppKit. Se algo falhar no meio, fica
    // vazio, e a próxima atualização monta tudo de novo.
    let mut shown = take(Shown::default());
    let Some(changed) = changed_items(&shown.entries, entries) else {
        let (menu, new) = build(app, entries)?;
        tray.set_menu(Some(menu))?;
        take(new);
        return Ok(());
    };
    for i in changed {
        if let Some(item) = &shown.items[i] {
            match &entries[i] {
                Entry::Info(text) => item.set_text(literal(text))?,
                Entry::Item { text, enabled, .. } => {
                    item.set_text(literal(text))?;
                    item.set_enabled(*enabled)?;
                }
                Entry::Separator => {}
            }
        }
    }
    shown.entries = entries.to_vec();
    take(shown);
    Ok(())
}

fn build(app: &AppHandle, entries: &[Entry]) -> tauri::Result<(Menu<Wry>, Shown)> {
    let mut menu = MenuBuilder::new(app);
    let mut items = Vec::with_capacity(entries.len());
    for entry in entries {
        let item = match entry {
            Entry::Separator => None,
            Entry::Info(text) => Some(MenuItemBuilder::new(literal(text)).enabled(false)),
            Entry::Item {
                action,
                text,
                enabled,
            } => Some(MenuItemBuilder::with_id(action.id(), literal(text)).enabled(*enabled)),
        };
        let item = item.map(|item| item.build(app)).transpose()?;
        menu = match &item {
            Some(item) => menu.item(item),
            None => menu.separator(),
        };
        items.push(item);
    }
    let entries = entries.to_vec();
    Ok((menu.build()?, Shown { entries, items }))
}

/// `&` marca a tecla de acesso nos menus; dobrado, aparece como texto.
fn literal(text: &str) -> String {
    text.replace('&', "&&")
}

/// Menu do app, ativo com a janela em foco. Substitui o padrão do Tauri por causa do Cmd+Q: o "Sair"
/// de lá encerra pelo AppKit, sem passar pelo `ExitRequested`. O "Editar" é o que faz copiar e colar
/// funcionarem na WebView.
pub fn app_menu(app: &AppHandle) -> tauri::Result<Menu<Wry>> {
    let quit = MenuItemBuilder::with_id(Action::Quit.id(), "Sair do KageKoe")
        .accelerator("CmdOrCtrl+Q")
        .build(app)?;
    let main = SubmenuBuilder::new(app, "KageKoe").item(&quit).build()?;
    let edit = SubmenuBuilder::new(app, "Editar")
        .undo_with_text("Desfazer")
        .redo_with_text("Refazer")
        .separator()
        .cut_with_text("Recortar")
        .copy_with_text("Copiar")
        .paste_with_text("Colar")
        .select_all_with_text("Selecionar tudo")
        .build()?;
    let window = SubmenuBuilder::new(app, "Janela")
        .close_window_with_text("Fechar")
        .build()?;
    MenuBuilder::new(app)
        .items(&[&main, &edit, &window])
        .build()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_icon_is_a_monochrome_template() {
        let icon = icon();
        assert_eq!((icon.width(), icon.height()), (ICON_SIZE, ICON_SIZE));
        let pixels: Vec<&[u8]> = icon.rgba().chunks(4).collect();
        assert_eq!(pixels.len(), (ICON_SIZE * ICON_SIZE) as usize);
        assert!(pixels.iter().all(|p| p[..3] == [0, 0, 0]), "tem cor");
        assert!(pixels.iter().any(|p| p[3] == 255), "vazio");
        assert!(pixels.iter().any(|p| p[3] == 0), "cheio");
    }

    #[test]
    fn an_ampersand_is_not_an_access_key() {
        assert_eq!(literal("P&D"), "P&&D");
    }
}
