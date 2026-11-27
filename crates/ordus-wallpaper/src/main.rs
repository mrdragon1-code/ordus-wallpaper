// In release l'app non apre la console: i messaggi vanno nel file di log (`%APPDATA%\Ordus\ordus.log`).
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod tray;

use std::fs;
use std::process::{Child, Command};
use std::time::{Duration, Instant, SystemTime};

use anyhow::{Context, Result};
use ordus_core::{BatteryPolicy, Config, DEFAULT_SHADER, config_path, error_path, log_path, shader_source, shaders_dir};
use ordus_desktop::{
    Monitor, PowerWatcher, ScreenRect, SystemState, Window, acquire_single_instance, covered_monitors, dump_desktop_tree,
    init_process, monitors, pump_messages, set_autostart, system_state, wait_message,
};
use ordus_render::{Frame, Rect, Renderer, Target};
use tray::{Tray, TrayAction};

/// Ogni quanto si rileggono configurazione e stato del sistema.
const POLL_INTERVAL: Duration = Duration::from_secs(1);
/// Attesa tra un controllo e l'altro quando il wallpaper è in pausa: il processo resta addormentato.
const PAUSED_WAIT: Duration = Duration::from_millis(500);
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

struct App {
    config: Config,
    config_mtime: Option<SystemTime>,
    tray: Option<Tray>,
    settings: Option<Child>,
    start: Instant,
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
        if force || !renderer.has_shader() || new.shader != self.config.shader {
            self.load_shader(renderer, &new.shader);
        }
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

    fn load_shader(&self, renderer: &mut Renderer, id: &str) {
        match shader_source(id).and_then(|source| renderer.set_shader(&source)) {
            Ok(()) => self.report_error(None),
            Err(err) => {
                let message = format!("shader {id}: {err:#}");
                log::warn!("{message}");
                self.report_error(Some(&message));
                // Senza nessuno shader attivo (primo avvio) si ripiega su quello predefinito.
                if !renderer.has_shader()
                    && let Err(err) = shader_source(DEFAULT_SHADER).and_then(|source| renderer.set_shader(&source))
                {
                    log::error!("shader predefinito non valido: {err:#}");
                }
            }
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
            if !windowed {
                env = Environment::poll();
            }
        }

        window.fit_to_parent();
        let plan = plan_frame(window, &app.config, &env, windowed);
        if plan.is_some() != was_active {
            was_active = plan.is_some();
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

        renderer.resize(plan.size.0, plan.size.1);
        if renderer.render(app.start.elapsed().as_secs_f64(), &plan.views) == Frame::Lost {
            return Ok(Outcome::Restart);
        }

        next_frame = (next_frame + plan.frame_time).max(Instant::now());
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
    let mut app = App { config, config_mtime: config_mtime(), tray, settings: None, start: Instant::now() };

    if windowed {
        let window = Window::new_windowed("Ordus Wallpaper", 1280, 720)?;
        run_session(&window, &mut app, true)?;
        return Ok(());
    }

    let mut first_attempt = true;
    loop {
        match Window::new_wallpaper() {
            Ok((window, _layout)) => match run_session(&window, &mut app, false)? {
                Outcome::Quit => return Ok(()),
                Outcome::Restart => {}
            },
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
