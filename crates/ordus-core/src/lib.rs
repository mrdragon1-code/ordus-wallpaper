//! Configurazione condivisa tra il processo wallpaper e la UI di configurazione, più gli shader inclusi.
//! Non dipende da Windows: i percorsi usano la variabile d'ambiente `APPDATA`.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

pub const APP_NAME: &str = "Ordus Wallpaper";

pub mod library;

/// Shader inclusi nell'eseguibile. Il contratto è lo stesso degli shader personalizzati:
/// una funzione `shade(pixel: vec2<f32>) -> vec4<f32>`.
pub struct BuiltinShader {
    pub id: &'static str,
    pub label: &'static str,
    pub source: &'static str,
}

pub const BUILTIN_SHADERS: &[BuiltinShader] = &[
    BuiltinShader { id: "plasma", label: "Plasma", source: include_str!("../shaders/plasma.wgsl") },
    BuiltinShader { id: "waves", label: "Onde", source: include_str!("../shaders/waves.wgsl") },
    BuiltinShader { id: "embers", label: "Brace", source: include_str!("../shaders/embers.wgsl") },
];

pub const DEFAULT_SHADER: &str = "plasma";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BatteryPolicy {
    /// Nessuna restrizione.
    Ignore,
    /// Dimezza i fotogrammi al secondo.
    Halve,
    /// Ferma il wallpaper.
    Pause,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Id di uno shader incluso, oppure nome di un file `.wgsl` nella cartella degli shader.
    pub shader: String,
    /// Id di uno sfondo della libreria (foto, GIF o video). Se vuoto si usa `shader`.
    pub active: String,
    pub fps: u32,
    /// Frazione della risoluzione a cui disegnare (poi scalata a schermo intero).
    pub render_scale: f32,
    pub paused: bool,
    pub pause_on_fullscreen: bool,
    pub pause_when_covered: bool,
    pub on_battery: BatteryPolicy,
    pub autostart: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            shader: DEFAULT_SHADER.to_owned(),
            active: String::new(),
            fps: 30,
            render_scale: 1.0,
            paused: false,
            pause_on_fullscreen: true,
            pause_when_covered: true,
            on_battery: BatteryPolicy::Halve,
            autostart: false,
        }
    }
}

impl Config {
    pub const FPS_RANGE: std::ops::RangeInclusive<u32> = 5..=60;
    pub const SCALE_RANGE: std::ops::RangeInclusive<f32> = 0.25..=1.0;

    /// Riporta nei limiti consentiti i valori fuori scala (file modificato a mano).
    pub fn sanitized(mut self) -> Self {
        self.fps = self.fps.clamp(*Self::FPS_RANGE.start(), *Self::FPS_RANGE.end());
        self.render_scale = if self.render_scale.is_finite() {
            self.render_scale.clamp(*Self::SCALE_RANGE.start(), *Self::SCALE_RANGE.end())
        } else {
            1.0
        };
        self
    }

    /// Legge la configurazione; se il file non esiste restituisce i valori predefiniti.
    pub fn load() -> Result<Self> {
        let path = config_path()?;
        match fs::read_to_string(&path) {
            Ok(text) => {
                let config: Self = toml::from_str(strip_bom(&text)).with_context(|| format!("lettura di {}", path.display()))?;
                Ok(config.sanitized())
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(err) => Err(err).with_context(|| format!("lettura di {}", path.display())),
        }
    }

    /// Salva in modo atomico (file temporaneo + rinomina) così chi legge non vede mai metà file.
    pub fn save(&self) -> Result<()> {
        let path = config_path()?;
        let text = toml::to_string_pretty(self).context("serializzazione della configurazione")?;
        let tmp = path.with_extension("toml.tmp");
        fs::write(&tmp, text).with_context(|| format!("scrittura di {}", tmp.display()))?;
        fs::rename(&tmp, &path).with_context(|| format!("scrittura di {}", path.display()))
    }
}

/// `%APPDATA%\Ordus`, creata se manca.
pub fn data_dir() -> Result<PathBuf> {
    let appdata = std::env::var_os("APPDATA").context("variabile APPDATA non impostata")?;
    let dir = PathBuf::from(appdata).join("Ordus");
    fs::create_dir_all(&dir).with_context(|| format!("creazione di {}", dir.display()))?;
    Ok(dir)
}

pub fn config_path() -> Result<PathBuf> {
    Ok(data_dir()?.join("config.toml"))
}

pub fn log_path() -> Result<PathBuf> {
    Ok(data_dir()?.join("ordus.log"))
}

/// File con l'ultimo errore di caricamento dello shader; vuoto o assente se tutto va bene.
pub fn error_path() -> Result<PathBuf> {
    Ok(data_dir()?.join("last_error.txt"))
}

pub fn shaders_dir() -> Result<PathBuf> {
    let dir = data_dir()?.join("shaders");
    fs::create_dir_all(&dir).with_context(|| format!("creazione di {}", dir.display()))?;
    Ok(dir)
}

/// Nomi dei file `.wgsl` personalizzati, in ordine alfabetico.
pub fn custom_shaders() -> Vec<String> {
    let Ok(dir) = shaders_dir() else { return Vec::new() };
    let mut names: Vec<String> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.path().extension().is_some_and(|ext| ext.eq_ignore_ascii_case("wgsl")))
        .filter_map(|entry| entry.file_name().into_string().ok())
        .collect();
    names.sort_unstable_by_key(|name| name.to_lowercase());
    names
}

/// Restituisce il sorgente WGSL dello shader scelto.
pub fn shader_source(id: &str) -> Result<String> {
    if let Some(builtin) = BUILTIN_SHADERS.iter().find(|s| s.id == id) {
        return Ok(builtin.source.to_owned());
    }
    // Solo il nome del file: niente percorsi, così la configurazione non può leggere file arbitrari.
    if Path::new(id).file_name().is_none_or(|name| name != id) {
        bail!("nome shader non valido: {id}");
    }
    let path = shaders_dir()?.join(id);
    let source = fs::read_to_string(&path).with_context(|| format!("lettura dello shader {}", path.display()))?;
    Ok(strip_bom(&source).to_owned())
}

/// Alcuni editor aggiungono un BOM UTF-8 all'inizio dei file; il parser WGSL e quello TOML lo rifiutano.
fn strip_bom(text: &str) -> &str {
    text.trim_start_matches('\u{feff}')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitized_clamps_out_of_range_values() {
        let config = Config { fps: 1000, render_scale: f32::NAN, ..Config::default() }.sanitized();
        assert_eq!(config.fps, 60);
        assert_eq!(config.render_scale, 1.0);
    }

    #[test]
    fn partial_file_uses_defaults() {
        let config: Config = toml::from_str("fps = 20").unwrap();
        assert_eq!(config.fps, 20);
        assert_eq!(config.shader, DEFAULT_SHADER);
    }

    #[test]
    fn round_trips_through_toml() {
        let config = Config { on_battery: BatteryPolicy::Pause, autostart: true, ..Config::default() };
        let parsed: Config = toml::from_str(&toml::to_string_pretty(&config).unwrap()).unwrap();
        assert_eq!(parsed, config);
    }

    #[test]
    fn bom_is_ignored() {
        assert_eq!(strip_bom("\u{feff}fn shade() {}"), "fn shade() {}");
        let config: Config = toml::from_str(strip_bom("\u{feff}fps = 24")).unwrap();
        assert_eq!(config.fps, 24);
    }

    #[test]
    fn rejects_paths_as_shader_ids() {
        assert!(shader_source("..\\secret.wgsl").is_err());
        assert!(shader_source("C:\\windows\\win.ini").is_err());
    }
}
