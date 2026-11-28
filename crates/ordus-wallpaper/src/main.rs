// In release l'app non apre la console: i messaggi vanno nel file di log (`%APPDATA%\Ordus\ordus.log`).
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod tray;

use std::fs;
use std::process::{Child, Command};
use std::time::{Duration, Instant, SystemTime};

use anyhow::{Context, Result};
use ordus_core::library::{Fit, LibraryItem};
use ordus_core::{BatteryPolicy, Config, DEFAULT_SHADER, config_path, error_path, log_path, shader_source, shaders_dir};
use ordus_desktop::{
    Monitor, PowerWatcher, ScreenRect, SystemState, Window, acquire_single_instance, covered_monitors, dump_desktop_tree,
    init_process, monitors, pump_messages, set_autostart, system_state, wait_message,
};
use ordus_media::Player;
use ordus_render::{Frame, MediaFit, Rect, Renderer, Target};
use tray::{Tray, TrayAction};

/// Ogni quanto si rileggono configurazione e stato del sistema.
const POLL_INTERVAL: Duration = Duration::from_secs(1);
/// Attesa tra un controllo e l'altro quando il wallpaper è in pausa: il processo resta addormentato.
const PAUSED_WAIT: Duration = Duration::from_millis(500);
/// Una foto non cambia: la si ridisegna di rado, solo per sicurezza se il sistema perde l'immagine.
const STATIC_FRAME_TIME: Duration = Duration::from_secs(1);
/// Ogni quanto si controlla se la decodifica ha prodotto il primo frame.
const LOADING_POLL: Duration = Duration::from_millis(30);
/// Ogni quanto si riprova a caricare uno sfondo il cui file mancava (disco esterno o di rete non ancora collegato).
const MEDIA_RETRY_INTERVAL: Duration = Duration::from_secs(15);
/// Risoluzione massima quando non si riesce a leggere quella dei monitor.
const DEFAULT_MAX_MEDIA_SIZE: (u32, u32) = (3840, 2160);
const REATTACH_DELAY: Duration = Duration::from_secs(1);
const MAX_LOG_BYTES: u64 = 512 * 1024;

enum Outcome {
    Quit,
    /// Finestra o surface perse (Explorer riavviato, GPU reset): si ricrea tutto.
    Restart,
}

fn init_logging() {
    let mut builder = env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info"));
    if let Ok(path) = log_path() {
        if fs::metadata(&path).is_ok_and(|m| m.len() > MAX_LOG_BYTES) {
            let _ = fs::remove_file(&path);
        }
        if let Ok(file) = fs::OpenOptions::new().create(true).append(true).open(&path) {
            builder.target(env_logger::Target::Pipe(Box::new(file)));
        }
    }
    builder.init();
}

fn config_mtime() -> Option<SystemTime> {
    fs::metadata(config_path().ok()?).ok()?.modified().ok()
}

/// Sorgente attualmente caricata nel renderer.
#[derive(Clone, PartialEq, Eq)]
enum Loaded {
    Nothing,
    Shader(String),
    /// Id di uno sfondo della libreria.
    Media(String),
}

fn media_fit(fit: Fit) -> MediaFit {
    match fit {
        Fit::Fill => MediaFit::Fill,
        Fit::Fit => MediaFit::Fit,
        Fit::Stretch => MediaFit::Stretch,
        Fit::Center => MediaFit::Center,
        Fit::Tile => MediaFit::Tile,
    }
}

/// Le immagini non servono più grandi del monitor più grande.
fn max_media_size() -> (u32, u32) {
    let list = monitors();
    let width = list.iter().map(|m| m.bounds.width()).max().unwrap_or(0);
    let height = list.iter().map(|m| m.bounds.height()).max().unwrap_or(0);
    if width > 0 && height > 0 { (width as u32, height as u32) } else { DEFAULT_MAX_MEDIA_SIZE }
}

struct App {
    config: Config,
    config_mtime: Option<SystemTime>,
    tray: Option<Tray>,
    settings: Option<Child>,
    start: Instant,
    loaded: Loaded,
    player: Option<Player>,
    /// Data dell'ultima modifica dei metadati dello sfondo attivo.
    item_mtime: Option<SystemTime>,
    /// `true` finché il player non ha prodotto il primo frame: nel frattempo resta visibile l'immagine precedente.
    waiting_for_frame: bool,
    /// Quando riprovare a caricare lo sfondo scelto, se all'ultimo tentativo il suo file non c'era.
    retry_media_at: Option<Instant>,
}

impl App {
    /// Elabora i messaggi di Windows e i comandi della tray. Restituisce `true` se l'app deve uscire.
    fn service(&mut self) -> bool {
        if !pump_messages() {
            return true;
        }
        let actions = self.tray.as_ref().map(Tray::poll).unwrap_or_default();
        for action in actions {
            match action {
                TrayAction::Quit => return true,
                TrayAction::SetPaused(paused) => {
                    self.config.paused = paused;
                    if let Err(err) = self.config.save() {
                        log::warn!("salvataggio della configurazione: {err:#}");
                    }
                    self.config_mtime = config_mtime();
                }
                TrayAction::OpenSettings => self.open_settings(),
                TrayAction::OpenShadersFolder => match shaders_dir() {
                    Ok(dir) => {
                        if let Err(err) = Command::new("explorer").arg(dir).spawn() {
                            log::warn!("apertura della cartella shader: {err}");
                        }
                    }
                    Err(err) => log::warn!("{err:#}"),
                },
            }
        }
        false
    }

    fn open_settings(&mut self) {
        // Una sola finestra di impostazioni alla volta.
        if let Some(child) = &mut self.settings
            && matches!(child.try_wait(), Ok(None))
        {
            return;
        }
        let Ok(exe) = std::env::current_exe() else { return };
        let path = exe.with_file_name("ordus-config.exe");
        match Command::new(&path).spawn() {
            Ok(child) => self.settings = Some(child),
            Err(err) => log::warn!("avvio di {}: {err}", path.display()),
        }
    }

    fn reload_config_if_changed(&mut self, renderer: &mut Renderer) {
        let mtime = config_mtime();
        if mtime == self.config_mtime {
            return;
        }
        self.config_mtime = mtime;
        match Config::load() {
            Ok(new) => self.apply_config(new, renderer, false),
            Err(err) => log::warn!("configurazione non valida, resta quella attuale: {err:#}"),
        }
    }

    fn apply_config(&mut self, new: Config, renderer: &mut Renderer, force: bool) {
        renderer.set_scale(new.render_scale);
        if force {
            // Renderer nuovo: non c'è niente di caricato.
            self.loaded = Loaded::Nothing;
        }
        self.sync_source(renderer, &new);
        if force || new.autostart != self.config.autostart {
            let result = std::env::current_exe()
                .context("percorso dell'eseguibile")
                .and_then(|exe| set_autostart(new.autostart, &exe));
            if let Err(err) = result {
                log::warn!("avvio automatico: {err:#}");
            }
        }
        if let Some(tray) = &self.tray {
            tray.set_paused(new.paused);
        }
        self.config = new;
    }

    /// Carica nel renderer la sorgente scelta nella configurazione, se non lo è già.
    fn sync_source(&mut self, renderer: &mut Renderer, config: &Config) {
        let wanted = if config.active.is_empty() {
            Loaded::Shader(config.shader.clone())
        } else {
            Loaded::Media(config.active.clone())
        };
        if self.loaded == wanted {
            return;
        }
        self.player = None;
        self.waiting_for_frame = false;
        let result = match &wanted {
            Loaded::Media(id) => self.start_media(renderer, id),
            Loaded::Shader(id) => self.load_shader(renderer, id),
            Loaded::Nothing => Ok(()),
        };
        match result {
            Ok(()) => {
                self.loaded = wanted;
                self.report_error(None);
            }
            Err(err) => self.fail(renderer, config, &format!("{err:#}")),
        }
    }

    /// Segnala l'errore e ripiega su uno shader, così lo sfondo non resta vuoto.
    fn fail(&mut self, renderer: &mut Renderer, config: &Config, message: &str) {
        log::warn!("{message}");
        self.report_error(Some(message));
        self.player = None;
        self.waiting_for_frame = false;
        for id in [config.shader.as_str(), DEFAULT_SHADER] {
            if self.load_shader(renderer, id).is_ok() {
                self.loaded = Loaded::Shader(id.to_owned());
                return;
            }
        }
        log::error!("nessuno shader utilizzabile");
    }

    fn start_media(&mut self, renderer: &mut Renderer, id: &str) -> Result<()> {
        let item = LibraryItem::load(id).map_err(|err| {
            log::debug!("sfondo {id}: {err:#}");
            anyhow::anyhow!("lo sfondo scelto non è più nella libreria")
        })?;
        if !item.source_exists() {
            self.retry_media_at = Some(Instant::now() + MEDIA_RETRY_INTERVAL);
            anyhow::bail!("file mancante: {}", item.path.display());
        }
        renderer.use_media_shader().context("shader dei contenuti")?;
        renderer.set_media_fit(media_fit(item.fit));
        self.player = Some(Player::open(&item.path, item.kind, max_media_size())?);
        self.waiting_for_frame = true;
        self.item_mtime = LibraryItem::modified(id);
        Ok(())
    }

    fn load_shader(&self, renderer: &mut Renderer, id: &str) -> Result<()> {
        shader_source(id)
            .and_then(|source| renderer.set_shader(&source))
            .with_context(|| format!("shader {id}"))
    }

    /// Riprova a caricare lo sfondo scelto se all'ultimo tentativo il suo file non c'era.
    fn retry_media_if_due(&mut self, renderer: &mut Renderer) {
        if self.retry_media_at.is_some_and(|at| Instant::now() >= at) {
            self.retry_media_at = None;
            let config = self.config.clone();
            self.sync_source(renderer, &config);
        }
    }

    /// Se i metadati dello sfondo attivo sono cambiati (adattamento, file), lo si ricarica.
    fn reload_media_if_changed(&mut self, renderer: &mut Renderer) {
        let Loaded::Media(id) = &self.loaded else { return };
        let mtime = LibraryItem::modified(id);
        if mtime == self.item_mtime {
            return;
        }
        self.item_mtime = mtime;
        let config = self.config.clone();
        self.loaded = Loaded::Nothing;
        self.sync_source(renderer, &config);
    }

    /// Carica nel renderer l'ultimo frame decodificato. Restituisce `true` se ce n'era uno nuovo.
    fn pump_media(&mut self, renderer: &mut Renderer) -> bool {
        let (error, frame) = match &self.player {
            Some(player) => (player.take_error(), player.take_frame()),
            None => return false,
        };
        let config = self.config.clone();
        if let Some(message) = error {
            self.fail(renderer, &config, &message);
            return true;
        }
        let Some(frame) = frame else { return false };
        self.waiting_for_frame = false;
        match renderer.set_media(frame.width, frame.height, &frame.rgba) {
            // Il buffer torna al decoder, che lo riempie con il frame successivo.
            Ok(()) => {
                if let Some(player) = &self.player {
                    player.recycle(frame.rgba);
                }
            }
            Err(err) => self.fail(renderer, &config, &format!("{err:#}")),
        }
        true
    }

    /// Ferma il decoder e dimentica lo sfondo caricato: serve quando la finestra e il renderer non esistono più.
    fn release_media(&mut self) {
        self.player = None;
        self.waiting_for_frame = false;
        self.retry_media_at = None;
        self.loaded = Loaded::Nothing;
    }

    /// Una foto non cambia nel tempo e non serve ridisegnarla a ogni frame.
    fn is_static(&self) -> bool {
        self.player.as_ref().is_some_and(|p| !p.is_animated()) && !self.waiting_for_frame
    }

    /// `true` se lo sfondo viene da un file (foto, GIF, video) e non da uno shader.
    fn is_media(&self) -> bool {
        self.player.is_some()
    }

    fn set_media_paused(&self, paused: bool) {
        if let Some(player) = &self.player {
            player.set_paused(paused);
        }
    }

    /// Un video con più fotogrammi al secondo di quelli impostati (o dimezzati a batteria) viene alleggerito.
    fn set_media_interval(&self, interval: Duration) {
        if let Some(player) = &self.player {
            player.set_min_frame_interval(interval);
        }
    }

    /// L'errore va nel file letto dalla UI di configurazione e nel tooltip della tray.
    fn report_error(&self, message: Option<&str>) {
        if let Ok(path) = error_path() {
            let _ = fs::write(path, message.unwrap_or_default());
        }
        if let Some(tray) = &self.tray {
            tray.set_error(message);
        }
    }
}

/// Fotografia dello stato del sistema, aggiornata una volta al secondo.
#[derive(Default)]
struct Environment {
    monitors: Vec<Monitor>,
    covered: Vec<bool>,
    system: SystemState,
}

impl Environment {
    fn poll() -> Self {
        let monitors = monitors();
        let covered = covered_monitors(&monitors);
        Self { monitors, covered, system: system_state() }
    }
}

/// Cosa disegnare nel prossimo frame.
struct Plan {
    size: (u32, u32),
    views: Vec<Rect>,
    frame_time: Duration,
}

fn frame_time(fps: u32) -> Duration {
    Duration::from_secs_f64(1.0 / fps.max(1) as f64)
}

/// Area del monitor in coordinate della finestra, tagliata ai bordi della finestra.
fn client_rect(bounds: ScreenRect, origin: (i32, i32), size: (u32, u32)) -> Option<Rect> {
    let clamp = |v: i32, max: u32| v.clamp(0, max as i32);
    let left = clamp(bounds.left - origin.0, size.0);
    let top = clamp(bounds.top - origin.1, size.1);
    let right = clamp(bounds.right - origin.0, size.0);
    let bottom = clamp(bounds.bottom - origin.1, size.1);
    (right > left && bottom > top).then(|| Rect {
        x: left as u32,
        y: top as u32,
        width: (right - left) as u32,
        height: (bottom - top) as u32,
    })
}

/// `None` se in questo momento non c'è niente da disegnare.
fn plan_frame(window: &Window, config: &Config, env: &Environment, windowed: bool) -> Option<Plan> {
    let size = window.client_size();
    if size.0 == 0 || size.1 == 0 {
        return None;
    }
    let full = Rect { x: 0, y: 0, width: size.0, height: size.1 };

    // La finestra di prova ignora le politiche di risparmio: serve a vedere lo shader.
    if windowed {
        return Some(Plan { size, views: vec![full], frame_time: frame_time(config.fps) });
    }

    let system = &env.system;
    let paused = config.paused
        || system.session_locked
        || system.display_off
        || (config.pause_on_fullscreen && system.fullscreen_app)
        || (system.on_battery && config.on_battery == BatteryPolicy::Pause);
    if paused {
        return None;
    }

    let origin = window.screen_origin();
    let views: Vec<Rect> = if env.monitors.is_empty() {
        vec![full]
    } else {
        env.monitors
            .iter()
            .zip(&env.covered)
            .filter(|(_, covered)| !(config.pause_when_covered && **covered))
            .filter_map(|(monitor, _)| client_rect(monitor.bounds, origin, size))
            .collect()
    };
    if views.is_empty() {
        return None;
    }

    let mut fps = config.fps;
    if system.on_battery && config.on_battery == BatteryPolicy::Halve {
        fps = (fps / 2).max(*Config::FPS_RANGE.start());
    }
    Some(Plan { size, views, frame_time: frame_time(fps) })
}

/// Disegna finché l'app non deve uscire o la finestra non va ricreata.
fn run_session(window: &Window, app: &mut App, windowed: bool) -> Result<Outcome> {
    let (width, height) = window.client_size();
    let (window_handle, display_handle) = window.raw_handles();
    let target = Target { window: window_handle, display: display_handle, width, height };
    // SAFETY: `window` vive più a lungo di questa funzione e `renderer` viene distrutto prima di uscirne.
    let mut renderer = unsafe { Renderer::new(&target) }.context("inizializzazione del renderer")?;
    let config = app.config.clone();
    app.apply_config(config, &mut renderer, true);

    let mut env = Environment::default();
    if !windowed {
        env = Environment::poll();
    }
    let mut last_poll = Instant::now();
    let mut next_frame = Instant::now();
    let mut was_active = true;
    let mut last_render = Instant::now();
    let mut last_views: Vec<Rect> = Vec::new();
    let mut force_render = true;

    loop {
        if !window.is_alive() {
            log::warn!("finestra persa (Explorer riavviato?), riaggancio");
            return Ok(Outcome::Restart);
        }
        if app.service() {
            return Ok(Outcome::Quit);
        }

        if last_poll.elapsed() >= POLL_INTERVAL {
            last_poll = Instant::now();
            app.reload_config_if_changed(&mut renderer);
            app.reload_media_if_changed(&mut renderer);
            app.retry_media_if_due(&mut renderer);
            if !windowed {
                env = Environment::poll();
            }
        }
        let uploaded = app.pump_media(&mut renderer);

        window.fit_to_parent();
        let plan = plan_frame(window, &app.config, &env, windowed);
        // In pausa il thread di decodifica dorme: non consuma CPU anche se lo sfondo è una GIF.
        app.set_media_paused(plan.is_none());
        if plan.is_some() != was_active {
            was_active = plan.is_some();
            // Alla ripresa si ridisegna subito, anche se il contenuto non è cambiato.
            force_render |= was_active;
            log::info!(
                "{} (coperti: {:?}, stato: {:?})",
                if was_active { "wallpaper attivo" } else { "wallpaper in pausa" },
                env.covered,
                env.system
            );
        }
        let Some(plan) = plan else {
            wait_message(PAUSED_WAIT);
            next_frame = Instant::now();
            continue;
        };
        if app.waiting_for_frame {
            // Finché il nuovo contenuto non è pronto non si disegna: resta visibile quello precedente.
            wait_message(LOADING_POLL);
            continue;
        }
        app.set_media_interval(plan.frame_time);

        // Foto, GIF e video cambiano solo quando arriva un frame: tra uno e l'altro si ridisegna solo
        // se cambiano i monitor visibili, alla ripresa da una pausa o, per sicurezza, ogni secondo.
        let due = force_render
            || uploaded
            || !app.is_media()
            || plan.views != last_views
            || last_render.elapsed() >= STATIC_FRAME_TIME;
        if due {
            renderer.resize(plan.size.0, plan.size.1);
            if renderer.render(app.start.elapsed().as_secs_f64(), &plan.views) == Frame::Lost {
                return Ok(Outcome::Restart);
            }
            last_render = Instant::now();
            last_views.clone_from(&plan.views);
            force_render = false;
        }
        let frame_time = if app.is_static() { STATIC_FRAME_TIME } else { plan.frame_time };
        next_frame = (next_frame + frame_time).max(Instant::now());
        loop {
            let now = Instant::now();
            if now >= next_frame {
                break;
            }
            wait_message(next_frame - now);
            if app.service() {
                return Ok(Outcome::Quit);
            }
        }
    }
}

fn main() -> Result<()> {
    init_logging();
    init_process();

    let args: Vec<String> = std::env::args().skip(1).collect();
    let has = |flag: &str| args.iter().any(|a| a == flag);

    if has("--probe") {
        dump_desktop_tree();
        return Ok(());
    }
    let windowed = has("--windowed");

    let _instance = if windowed {
        None
    } else {
        match acquire_single_instance()? {
            Some(guard) => Some(guard),
            None => {
                log::warn!("Ordus Wallpaper è già in esecuzione");
                return Ok(());
            }
        }
    };
    // Tenuto in vita per ricevere le notifiche sullo stato dello schermo.
    let _power_watcher = PowerWatcher::new().map_err(|err| log::warn!("stato dello schermo non disponibile: {err:#}")).ok();

    let config = Config::load().unwrap_or_else(|err| {
        log::warn!("configurazione non valida, uso i valori predefiniti: {err:#}");
        Config::default()
    });
    let tray = match Tray::new(config.paused) {
        Ok(tray) => Some(tray),
        Err(err) => {
            log::warn!("tray non disponibile: {err:#}");
            None
        }
    };
    let mut app = App {
        config,
        config_mtime: config_mtime(),
        tray,
        settings: None,
        start: Instant::now(),
        loaded: Loaded::Nothing,
        player: None,
        item_mtime: None,
        waiting_for_frame: false,
        retry_media_at: None,
    };

    if windowed {
        let window = Window::new_windowed("Ordus Wallpaper", 1280, 720)?;
        run_session(&window, &mut app, true)?;
        return Ok(());
    }

    let mut first_attempt = true;
    loop {
        match Window::new_wallpaper() {
            Ok((window, _layout)) => {
                match run_session(&window, &mut app, false) {
                    Ok(Outcome::Quit) => return Ok(()),
                    Ok(Outcome::Restart) => {}
                    // Il primo avvio fallito è un errore vero; dopo un riavvio di Explorer la GPU o la
                    // finestra possono non essere pronte subito: si riprova invece di uscire.
                    Err(err) if first_attempt => return Err(err),
                    Err(err) => log::warn!("sessione non riuscita, riprovo: {err:#}"),
                }
                // Senza finestra il video non deve continuare a decodificare.
                app.release_media();
            }
            Err(err) if first_attempt => {
                log::warn!("aggancio al desktop fallito ({err:#}), uso una finestra normale");
                let window = Window::new_windowed("Ordus Wallpaper", 1280, 720)?;
                run_session(&window, &mut app, true)?;
                return Ok(());
            }
            Err(err) => log::debug!("riaggancio non riuscito: {err:#}"),
        }
        first_attempt = false;

        // Pausa prima di riprovare, restando reattivi alla richiesta di uscita.
        wait_message(REATTACH_DELAY);
        if app.service() {
            return Ok(());
        }
    }
}
