//! Cache delle miniature della libreria, caricate come texture solo quando servono.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use eframe::egui::{self, ColorImage, TextureHandle, TextureOptions};
use ordus_core::library::LibraryItem;

/// Dopo un fallimento (file ancora in scrittura, disco lento) si riprova dopo questo tempo.
const RETRY_AFTER: Duration = Duration::from_secs(5);

#[derive(Default)]
pub struct Thumbnails {
    /// Per ogni sfondo la texture, oppure l'ora dell'ultimo tentativo fallito.
    textures: HashMap<String, Result<TextureHandle, Instant>>,
}

impl Thumbnails {
    /// La texture della miniatura di `item`; `None` se manca o non si legge.
    pub fn get(&mut self, ctx: &egui::Context, item: &LibraryItem) -> Option<TextureHandle> {
        let stale = matches!(self.textures.get(&item.id), Some(Err(failed_at)) if failed_at.elapsed() >= RETRY_AFTER);
        if stale {
            self.textures.remove(&item.id);
        }
        self.textures
            .entry(item.id.clone())
            .or_insert_with(|| load(ctx, item).ok_or_else(Instant::now))
            .as_ref()
            .ok()
            .cloned()
    }

    pub fn forget(&mut self, id: &str) {
        self.textures.remove(id);
    }
}

fn load(ctx: &egui::Context, item: &LibraryItem) -> Option<TextureHandle> {
    let path = item.thumbnail_path().ok()?;
    let image = image::open(path).ok()?.into_rgba8();
    let size = [image.width() as usize, image.height() as usize];
    let color = ColorImage::from_rgba_unmultiplied(size, image.as_raw());
    Some(ctx.load_texture(format!("thumbnail-{}", item.id), color, TextureOptions::LINEAR))
}
