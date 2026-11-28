//! Libreria degli sfondi: una cartella per sfondo in `%APPDATA%\Ordus\library\<id>` con `ordus.json`
//! (metadati) e la miniatura. Il file originale di foto, GIF e video viene solo referenziato.
//! Il formato è definito qui da zero: non è compatibile con quello di altre app.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::data_dir;

static NEXT_ID: AtomicU32 = AtomicU32::new(0);

const INFO_FILE: &str = "ordus.json";
pub const THUMBNAIL_FILE: &str = "thumb.jpg";
const FORMAT_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Picture,
    Gif,
    Video,
}

impl Kind {
    /// Riconosce il tipo dall'estensione del file; `None` se non è un formato supportato.
    pub fn from_path(path: &Path) -> Option<Self> {
        let ext = path.extension()?.to_str()?.to_ascii_lowercase();
        match ext.as_str() {
            "png" | "jpg" | "jpeg" | "bmp" | "webp" => Some(Self::Picture),
            "gif" => Some(Self::Gif),
            "mp4" | "m4v" | "mov" | "wmv" | "avi" | "mkv" | "webm" => Some(Self::Video),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Picture => "Foto",
            Self::Gif => "GIF",
            Self::Video => "Video",
        }
    }
}

/// Come l'immagine viene adattata al monitor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Fit {
    /// Riempie lo schermo tagliando i bordi in eccesso.
    #[default]
    Fill,
    /// Mostra tutta l'immagine, con bande nere se le proporzioni sono diverse.
    Fit,
    /// Deforma l'immagine per coprire lo schermo.
    Stretch,
    /// Dimensione originale al centro.
    Center,
    /// Ripete l'immagine.
    Tile,
}

impl Fit {
    pub const ALL: [Fit; 5] = [Fit::Fill, Fit::Fit, Fit::Stretch, Fit::Center, Fit::Tile];

    pub fn label(self) -> &'static str {
        match self {
            Self::Fill => "Riempi",
            Self::Fit => "Adatta",
            Self::Stretch => "Estendi",
            Self::Center => "Centra",
            Self::Tile => "Affianca",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LibraryItem {
    pub version: u32,
    pub id: String,
    pub title: String,
    pub kind: Kind,
    /// Percorso del file originale.
    pub path: PathBuf,
    pub fit: Fit,
    /// Secondi dall'epoca Unix al momento dell'aggiunta.
    pub added: u64,
}

impl Default for LibraryItem {
    fn default() -> Self {
        Self {
            version: FORMAT_VERSION,
            id: String::new(),
            title: String::new(),
            kind: Kind::Picture,
            path: PathBuf::new(),
            fit: Fit::default(),
            added: 0,
        }
    }
}

impl LibraryItem {
    /// Crea una voce nuova per `path` (non la salva). `None` se il formato non è supportato.
    pub fn for_file(path: &Path) -> Option<Self> {
        let kind = Kind::from_path(path)?;
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
        // Il contatore evita collisioni tra file importati nello stesso millisecondo.
        let counter = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        Some(Self {
            id: format!("{:x}{:04x}{:04x}", now.as_millis(), std::process::id() & 0xffff, counter & 0xffff),
            title: path.file_stem()?.to_string_lossy().into_owned(),
            kind,
            path: path.to_owned(),
            added: now.as_secs(),
            ..Self::default()
        })
    }

    pub fn dir(&self) -> Result<PathBuf> {
        item_dir(&self.id)
    }

    pub fn thumbnail_path(&self) -> Result<PathBuf> {
        Ok(self.dir()?.join(THUMBNAIL_FILE))
    }

    /// `true` se il file originale esiste ancora.
    pub fn source_exists(&self) -> bool {
        self.path.is_file()
    }

    pub fn load(id: &str) -> Result<Self> {
        let path = item_dir(id)?.join(INFO_FILE);
        let text = fs::read_to_string(&path).with_context(|| format!("lettura di {}", path.display()))?;
        let mut item: Self = serde_json::from_str(text.trim_start_matches('\u{feff}'))
            .with_context(|| format!("lettura di {}", path.display()))?;
        // L'id è il nome della cartella: se il file è stato copiato a mano, vince la cartella.
        item.id = id.to_owned();
        Ok(item)
    }

    /// Salva in modo atomico (file temporaneo + rinomina).
    pub fn save(&self) -> Result<()> {
        let dir = self.dir()?;
        fs::create_dir_all(&dir).with_context(|| format!("creazione di {}", dir.display()))?;
        let path = dir.join(INFO_FILE);
        let tmp = dir.join(format!("ordus.json.{}.{}.tmp", std::process::id(), NEXT_ID.fetch_add(1, Ordering::Relaxed)));
        let text = serde_json::to_string_pretty(self).context("serializzazione dello sfondo")?;
        fs::write(&tmp, text).with_context(|| format!("scrittura di {}", tmp.display()))?;
        fs::rename(&tmp, &path).with_context(|| format!("scrittura di {}", path.display()))
    }

    /// Data dell'ultima modifica dei metadati, per accorgersi di cambiamenti fatti da un altro processo.
    pub fn modified(id: &str) -> Option<SystemTime> {
        fs::metadata(item_dir(id).ok()?.join(INFO_FILE)).ok()?.modified().ok()
    }

    /// Elimina la voce e la miniatura; il file originale non viene toccato.
    pub fn remove(&self) -> Result<()> {
        let dir = self.dir()?;
        fs::remove_dir_all(&dir).with_context(|| format!("eliminazione di {}", dir.display()))
    }
}

pub fn library_dir() -> Result<PathBuf> {
    let dir = data_dir()?.join("library");
    fs::create_dir_all(&dir).with_context(|| format!("creazione di {}", dir.display()))?;
    Ok(dir)
}

/// Nomi che Windows riserva ai dispositivi: non si possono usare come nome di cartella.
fn is_reserved_name(id: &str) -> bool {
    let id = id.to_ascii_lowercase();
    matches!(id.as_str(), "con" | "prn" | "aux" | "nul")
        || (id.len() == 4 && (id.starts_with("com") || id.starts_with("lpt")) && id.as_bytes()[3].is_ascii_digit())
}

fn item_dir(id: &str) -> Result<PathBuf> {
    // L'id diventa un nome di cartella: niente separatori né componenti speciali.
    anyhow::ensure!(
        !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') && !is_reserved_name(id),
        "id dello sfondo non valido: {id}"
    );
    Ok(library_dir()?.join(id))
}

/// Tutti gli sfondi della libreria, dal più recente. Le cartelle illeggibili vengono saltate.
pub fn load_all() -> Vec<LibraryItem> {
    let Ok(dir) = library_dir() else { return Vec::new() };
    let mut items: Vec<LibraryItem> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.path().is_dir())
        .filter_map(|entry| LibraryItem::load(entry.file_name().to_str()?).ok())
        .collect();
    items.sort_by(|a, b| b.added.cmp(&a.added).then_with(|| a.title.cmp(&b.title)));
    items
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kind_is_detected_from_extension() {
        assert_eq!(Kind::from_path(Path::new("a.JPG")), Some(Kind::Picture));
        assert_eq!(Kind::from_path(Path::new("a.gif")), Some(Kind::Gif));
        assert_eq!(Kind::from_path(Path::new("C:\\v\\a.MP4")), Some(Kind::Video));
        assert_eq!(Kind::from_path(Path::new("a.txt")), None);
        assert_eq!(Kind::from_path(Path::new("senza_estensione")), None);
    }

    #[test]
    fn item_round_trips_through_json() {
        let item = LibraryItem {
            id: "abc".into(),
            title: "Mare".into(),
            kind: Kind::Video,
            path: PathBuf::from("C:\\v\\mare.mp4"),
            fit: Fit::Tile,
            added: 7,
            ..LibraryItem::default()
        };
        let parsed: LibraryItem = serde_json::from_str(&serde_json::to_string(&item).unwrap()).unwrap();
        assert_eq!(parsed, item);
    }

    #[test]
    fn partial_json_uses_defaults() {
        let item: LibraryItem = serde_json::from_str(r#"{"kind":"gif"}"#).unwrap();
        assert_eq!(item.kind, Kind::Gif);
        assert_eq!(item.fit, Fit::Fill);
    }

    #[test]
    fn ids_cannot_escape_the_library() {
        assert!(item_dir("..").is_err());
        assert!(item_dir("a/b").is_err());
        assert!(item_dir("").is_err());
        assert!(item_dir("a\\b").is_err());
        for reserved in ["con", "NUL", "Aux", "com1", "LPT9"] {
            assert!(item_dir(reserved).is_err(), "{reserved}");
        }
        assert!(item_dir("com").is_ok() && item_dir("console").is_ok());
    }

    #[test]
    fn unsupported_files_are_rejected() {
        assert!(LibraryItem::for_file(Path::new("nota.txt")).is_none());
        assert!(LibraryItem::for_file(Path::new("foto.png")).is_some());
    }

    #[test]
    fn ids_are_unique_within_the_same_millisecond() {
        let a = LibraryItem::for_file(Path::new("a.png")).unwrap();
        let b = LibraryItem::for_file(Path::new("a.png")).unwrap();
        assert_ne!(a.id, b.id);
    }
}
