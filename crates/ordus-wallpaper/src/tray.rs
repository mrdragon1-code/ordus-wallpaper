//! Icona nell'area di notifica con il menu rapido.

use anyhow::{Context, Result};
use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder};

const TOOLTIP: &str = "Ordus Wallpaper";

pub enum TrayAction {
    /// Il nuovo stato di pausa scelto dall'utente.
    SetPaused(bool),
    OpenSettings,
    OpenShadersFolder,
    Quit,
}

pub struct Tray {
    icon: TrayIcon,
    pause: CheckMenuItem,
    settings: MenuId,
    shaders: MenuId,
    quit: MenuId,
}

impl Tray {
    pub fn new(paused: bool) -> Result<Self> {
        let pause = CheckMenuItem::new("In pausa", true, paused, None);
        let settings = MenuItem::new("Impostazioni…", true, None);
        let shaders = MenuItem::new("Apri cartella shader", true, None);
        let quit = MenuItem::new("Esci", true, None);

        let menu = Menu::new();
        menu.append_items(&[&pause, &PredefinedMenuItem::separator(), &settings, &shaders, &PredefinedMenuItem::separator(), &quit])
            .context("creazione del menu")?;

        let icon = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_tooltip(TOOLTIP)
            .with_icon(make_icon()?)
            .build()
            .context("creazione dell'icona nella tray")?;

        Ok(Self { icon, pause, settings: settings.id().clone(), shaders: shaders.id().clone(), quit: quit.id().clone() })
    }

    pub fn set_paused(&self, paused: bool) {
        if self.pause.is_checked() != paused {
            self.pause.set_checked(paused);
        }
    }

    /// Mostra un errore (per esempio di uno shader) nel tooltip; `None` ripristina il testo normale.
    pub fn set_error(&self, error: Option<&str>) {
        let text = match error {
            // Il tooltip di Windows è limitato a 127 caratteri.
            Some(error) => {
                let first_line = error.lines().next().unwrap_or_default();
                let short: String = format!("{TOOLTIP} - errore: {first_line}").chars().take(120).collect();
                short
            }
            None => TOOLTIP.to_owned(),
        };
        let _ = self.icon.set_tooltip(Some(text));
    }

    /// Azioni richieste dall'utente dall'ultima chiamata.
    pub fn poll(&self) -> Vec<TrayAction> {
        let mut actions = Vec::new();
        while let Ok(event) = MenuEvent::receiver().try_recv() {
            if event.id == self.quit {
                actions.push(TrayAction::Quit);
            } else if event.id == self.settings {
                actions.push(TrayAction::OpenSettings);
            } else if event.id == self.shaders {
                actions.push(TrayAction::OpenShadersFolder);
            } else if event.id == *self.pause.id() {
                // La casella cambia stato da sola al clic: basta leggerla.
                actions.push(TrayAction::SetPaused(self.pause.is_checked()));
            }
        }
        actions
    }
}

/// Cerchio con sfumatura di colori, disegnato a mano per non dipendere da un file immagine.
fn make_icon() -> Result<Icon> {
    const SIZE: u32 = 32;
    let center = (SIZE as f32 - 1.0) / 2.0;
    let radius = SIZE as f32 / 2.0 - 1.0;
    let mut rgba = Vec::with_capacity((SIZE * SIZE * 4) as usize);
    for y in 0..SIZE {
        for x in 0..SIZE {
            let (dx, dy) = (x as f32 - center, y as f32 - center);
            let distance = (dx * dx + dy * dy).sqrt();
            let alpha = (radius + 0.5 - distance).clamp(0.0, 1.0);
            let angle = dy.atan2(dx);
            let wave = |phase: f32| 0.5 + 0.5 * (angle + phase).cos();
            rgba.extend_from_slice(&[
                (wave(0.0) * 200.0 + 40.0) as u8,
                (wave(2.1) * 200.0 + 40.0) as u8,
                (wave(4.2) * 200.0 + 40.0) as u8,
                (alpha * 255.0) as u8,
            ]);
        }
    }
    Icon::from_rgba(rgba, SIZE, SIZE).context("creazione dell'icona")
}
