//! Windows : l'app vit dans les petites icônes, près de l'heure, et n'occupe pas la barre des tâches. Fermer ou réduire
//! la fenêtre la range là ; un clic sur l'icône la rouvre. « Quitter » est dans son menu (clic droit).

use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager, WindowEvent};

fn menu(app: &AppHandle, ouvrir: &str, quitter: &str) -> tauri::Result<Menu<tauri::Wry>> {
    Menu::with_items(app, &[&MenuItem::with_id(app, "ouvrir", ouvrir, true, None::<&str>)?, &MenuItem::with_id(app, "quitter", quitter, true, None::<&str>)?])
}

/// Pose l'icône et branche la fenêtre principale dessus.
pub fn poser(app: &AppHandle) -> tauri::Result<()> {
    let mut icone = TrayIconBuilder::with_id("app")
        .tooltip("ios-scrcpy")
        .menu(&menu(app, "Ouvrir ios-scrcpy", "Quitter")?)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, ev| match ev.id().as_ref() {
            "ouvrir" => montrer(app),
            "quitter" => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|icone, ev| {
            if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = ev {
                montrer(icone.app_handle());
            }
        });
    if let Some(image) = app.default_window_icon() {
        icone = icone.icon(image.clone());
    }
    icone.build(app)?;
    if let Some(fenetre) = app.get_window("main") {
        let app = app.clone();
        fenetre.clone().on_window_event(move |ev| match ev {
            WindowEvent::CloseRequested { api, .. } => {
                api.prevent_close();
                ranger(&app);
            }
            WindowEvent::Resized(_) if fenetre.is_minimized().unwrap_or(false) => ranger(&app),
            _ => {}
        });
    }
    Ok(())
}

/// La page est cachée aussi, pas seulement la fenêtre : les écrans en direct s'arrêtent tant qu'on ne la regarde pas.
pub fn ranger(app: &AppHandle) {
    if let Some(v) = app.get_webview("main") {
        let _ = v.hide();
    }
    if let Some(f) = app.get_window("main") {
        let _ = f.hide();
    }
}

pub fn montrer(app: &AppHandle) {
    if let Some(f) = app.get_window("main") {
        let _ = f.unminimize();
        let _ = f.show();
        let _ = f.set_skip_taskbar(true);
        let _ = f.set_focus();
    }
    if let Some(v) = app.get_webview("main") {
        let _ = v.show();
        let _ = v.set_focus();
    }
}

/// Textes du menu dans la langue de l'app.
pub fn textes(app: &AppHandle, ouvrir: &str, quitter: &str) -> tauri::Result<()> {
    if let Some(i) = app.tray_by_id("app") {
        i.set_menu(Some(menu(app, ouvrir, quitter)?))?;
    }
    Ok(())
}
