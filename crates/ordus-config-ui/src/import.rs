//! Importazione di file nella libreria, in un thread a parte per non bloccare la finestra.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;

use anyhow::{Context, Result, ensure};
use eframe::egui;
use ordus_core::library::LibraryItem;

pub enum ImportEvent {
    Added(LibraryItem),
    Failed { name: String, reason: String },
}

pub struct Importer {
    sender: Sender<ImportEvent>,
    receiver: Receiver<ImportEvent>,
    pending: usize,
}

impl Default for Importer {
    fn default() -> Self {
        let (sender, receiver) = mpsc::channel();
        Self { sender, receiver, pending: 0 }
    }
}

impl Importer {
    pub fn is_busy(&self) -> bool {
        self.pending > 0
    }

    /// Avvia l'importazione di `paths`. I file già presenti in `existing` vengono segnalati e saltati.
    pub fn start(&mut self, ctx: &egui::Context, paths: Vec<PathBuf>, existing: &HashSet<PathBuf>) {
        let mut seen: HashSet<String> = existing.iter().map(|path| path_key(path)).collect();
        let mut to_import = Vec::new();
        for path in paths {
            if seen.insert(path_key(&path)) {
                to_import.push(path);
            } else {
                let _ = self.sender.send(ImportEvent::Failed { name: file_name(&path), reason: "è già nella libreria".into() });
                self.pending += 1;
            }
        }
        if to_import.is_empty() {
            ctx.request_repaint();
            return;
        }

        self.pending += to_import.len();
        let sender = self.sender.clone();
        let ctx = ctx.clone();
        thread::spawn(move || {
            for path in to_import {
                let event = match import_one(&path) {
                    Ok(item) => ImportEvent::Added(item),
                    Err(err) => ImportEvent::Failed { name: file_name(&path), reason: format!("{err:#}") },
                };
                if sender.send(event).is_err() {
                    return;
                }
                ctx.request_repaint();
            }
        });
    }

    /// Gli esiti arrivati dall'ultima chiamata.
    pub fn poll(&mut self) -> Vec<ImportEvent> {
        let events: Vec<ImportEvent> = self.receiver.try_iter().collect();
        self.pending = self.pending.saturating_sub(events.len());
        events
    }
}

/// Chiave per riconoscere lo stesso file: Windows non distingue maiuscole e minuscole e accetta sia la barra
/// normale sia quella rovesciata.
fn path_key(path: &Path) -> String {
    path.to_string_lossy().to_lowercase().replace('/', "\\")
}

fn file_name(path: &Path) -> String {
    path.file_name().map_or_else(|| path.display().to_string(), |name| name.to_string_lossy().into_owned())
}

fn import_one(path: &Path) -> Result<LibraryItem> {
    let item = LibraryItem::for_file(path).with_context(|| {
        let ext = path.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
        format!("formato {ext} non supportato")
    })?;
    ensure!(path.is_file(), "il file non esiste");

    let dir = item.dir()?;
    fs::create_dir_all(&dir).with_context(|| format!("creazione di {}", dir.display()))?;
    let result = ordus_media::create_thumbnail(&item.path, item.kind, &item.thumbnail_path()?).and_then(|()| item.save());
    if let Err(err) = result {
        // Non lascia cartelle a metà nella libreria.
        let _ = fs::remove_dir_all(&dir);
        return Err(err);
    }
    Ok(item)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Un solo test tocca `APPDATA`, perché la variabile vale per tutto il processo.
    #[test]
    fn imports_a_picture_and_rejects_bad_files() {
        let root = std::env::temp_dir().join(format!("ordus_import_test_{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        // SAFETY: nessun altro thread di questo test legge o scrive l'ambiente.
        unsafe { std::env::set_var("APPDATA", &root) };

        let picture = root.join("mare.png");
        image::RgbaImage::from_pixel(64, 36, image::Rgba([10, 120, 200, 255])).save(&picture).unwrap();

        let item = import_one(&picture).unwrap();
        assert_eq!(item.title, "mare");
        assert!(item.thumbnail_path().unwrap().is_file());
        assert_eq!(LibraryItem::load(&item.id).unwrap(), item);

        let text = root.join("nota.txt");
        fs::write(&text, "x").unwrap();
        assert!(format!("{:#}", import_one(&text).unwrap_err()).contains("non supportato"));
        let video = root.join("film.mp4");
        fs::write(&video, "x").unwrap();
        assert!(format!("{:#}", import_one(&video).unwrap_err()).contains("Windows non riesce ad aprire"));
        assert!(import_one(&root.join("assente.png")).is_err());
        assert_eq!(path_key(Path::new("C:/Foto/Mare.PNG")), path_key(Path::new("c:\\foto\\mare.png")));
        // Nessuna cartella a metà dopo un'importazione fallita.
        assert_eq!(ordus_core::library::load_all().len(), 1);

        fs::remove_dir_all(&root).unwrap();
    }
}