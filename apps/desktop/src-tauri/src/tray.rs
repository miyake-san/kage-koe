//! O ícone e os menus de verdade. Só a thread principal chama este módulo.

use tauri::image::Image;
use tauri::menu::{Menu, MenuBuilder, MenuItemBuilder, SubmenuBuilder};
use tauri::tray::{TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Wry};

use crate::desktop;
use crate::menu::{Action, Entry};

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

pub fn create(app: &AppHandle, entries: &[Entry]) -> tauri::Result<()> {
    TrayIconBuilder::with_id(TRAY_ID)
        .icon_templated(icon())
        .menu(&build(app, entries)?)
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

/// Troca o menu inteiro. O ícone não muda.
pub fn update(app: &AppHandle, entries: &[Entry]) -> tauri::Result<()> {
    if let Some(tray) = app.tray_by_id(TRAY_ID) {
        tray.set_menu(Some(build(app, entries)?))?;
    }
    Ok(())
}

fn build(app: &AppHandle, entries: &[Entry]) -> tauri::Result<Menu<Wry>> {
    let mut menu = MenuBuilder::new(app);
    for entry in entries {
        menu = match entry {
            Entry::Separator => menu.separator(),
            Entry::Info(text) => menu.item(
                &MenuItemBuilder::new(literal(text))
                    .enabled(false)
                    .build(app)?,
            ),
            Entry::Item {
                action,
                text,
                enabled,
            } => menu.item(
                &MenuItemBuilder::with_id(action.id(), literal(text))
                    .enabled(*enabled)
                    .build(app)?,
            ),
        };
    }
    menu.build()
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
