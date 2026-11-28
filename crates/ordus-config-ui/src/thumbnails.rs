//! Cache delle miniature della libreria, caricate come texture solo quando servono.

use std::collections::HashMap;

use eframe::egui::{self, ColorImage, TextureHandle, TextureOptions};
use ordus_core::library::LibraryItem;

#[derive(Default)]
pub struct Thumbnails {
    textures: HashMap<String, Option<TextureHandle>>,
}

impl Thumbnails {
    /// La texture della miniatura di `item`; `None` se manca o non si legge.
    pub fn get(&mut self, ctx: &egui::Context, item: &LibraryItem) -> Option<TextureHandle> {
        self.textures.entry(item.id.clone()).or_insert_with(|| load(ctx, item)).clone()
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
