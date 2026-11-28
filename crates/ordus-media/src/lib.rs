//! Decodifica di foto, GIF e video per lo sfondo, e miniature per la libreria.
//! Non conosce wgpu né egui: produce frame RGBA che il renderer carica in una texture.

use std::fs::File;
use std::io::BufReader;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use image::codecs::gif::GifDecoder;
use image::codecs::webp::WebPDecoder;
use image::imageops::FilterType;
use image::{AnimationDecoder, DynamicImage, Frames, ImageFormat, ImageReader, RgbaImage};
use ordus_core::library::Kind;

mod video;

/// Lato massimo di un frame: il limite predefinito delle texture 2D di wgpu.
pub const MAX_TEXTURE_SIZE: u32 = 8192;
pub const THUMBNAIL_SIZE: (u32, u32) = (320, 180);
/// Molte GIF dichiarano ritardi minimi (0 o 10 ms) che i browser trattano come 100 ms: facciamo lo stesso.
const MIN_FRAME_DELAY: Duration = Duration::from_millis(20);
const DEFAULT_FRAME_DELAY: Duration = Duration::from_millis(100);
/// Errori consecutivi tollerati su un'animazione che aveva già girato bene, e attesa tra un tentativo e l'altro.
const MAX_STRIKES: u32 = 3;
const RETRY_DELAY: Duration = Duration::from_millis(500);

/// Immagine RGBA a 8 bit per canale, non premoltiplicata.
pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

#[derive(Default)]
struct Control {
    stop: bool,
    paused: bool,
}

struct Shared {
    frame: Mutex<Option<Frame>>,
    error: Mutex<Option<String>>,
    control: Mutex<Control>,
    wake: Condvar,
    /// Buffer di un frame già mostrato, che il decoder può riusare invece di allocarne uno nuovo.
    spare: Mutex<Option<Vec<u8>>>,
    /// Intervallo minimo tra due frame pubblicati, in microsecondi (0 = nessun limite).
    min_interval_us: AtomicU64,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    // Un thread di decodifica andato in panic non deve bloccare lo sfondo.
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl Shared {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            frame: Mutex::new(None),
            error: Mutex::new(None),
            control: Mutex::new(Control::default()),
            wake: Condvar::new(),
            spare: Mutex::new(None),
            min_interval_us: AtomicU64::new(0),
        })
    }

    fn is_stopped(&self) -> bool {
        lock(&self.control).stop
    }

    /// Pubblica il frame; `false` se nel frattempo lo sfondo è cambiato e il risultato non serve più.
    fn publish(&self, frame: Frame) -> bool {
        if self.is_stopped() {
            return false;
        }
        // Un frame mai ritirato viene sostituito: il suo buffer torna disponibile.
        if let Some(unused) = lock(&self.frame).replace(frame) {
            self.recycle(unused.rgba);
        }
        true
    }

    fn take_spare(&self) -> Vec<u8> {
        lock(&self.spare).take().unwrap_or_default()
    }

    fn recycle(&self, buffer: Vec<u8>) {
        *lock(&self.spare) = Some(buffer);
    }

    fn min_frame_interval(&self) -> Duration {
        Duration::from_micros(self.min_interval_us.load(Ordering::Relaxed))
    }

    /// Attende `duration`, restando fermo finché il player è in pausa. `false` se va interrotto.
    fn sleep(&self, duration: Duration) -> bool {
        let deadline = Instant::now() + duration;
        let mut control = lock(&self.control);
        loop {
            if control.stop {
                return false;
            }
            if control.paused {
                control = self.wake.wait(control).unwrap_or_else(|poisoned| poisoned.into_inner());
                continue;
            }
            let now = Instant::now();
            if now >= deadline {
                return true;
            }
            control = self.wake.wait_timeout(control, deadline - now).unwrap_or_else(|poisoned| poisoned.into_inner()).0;
        }
    }
}

/// Sorgente di frame per uno sfondo. La decodifica avviene su un thread dedicato che pubblica
/// l'ultimo frame; chi disegna lo ritira con `take_frame`.
pub struct Player {
    shared: Arc<Shared>,
    animated: bool,
}

impl Player {
    /// Avvia la decodifica di `path`. I frame vengono ridotti (mai ingranditi) per stare in `max_size`.
    pub fn open(path: &Path, kind: Kind, max_size: (u32, u32)) -> Result<Self> {
        let max_size = (max_size.0.clamp(1, MAX_TEXTURE_SIZE), max_size.1.clamp(1, MAX_TEXTURE_SIZE));
        let webp = is_webp(path);
        // Un WebP può essere statico o animato: lo si capisce solo guardando il file.
        let animated = match kind {
            Kind::Gif | Kind::Video => true,
            _ if webp => webp_is_animated(path)?,
            _ => false,
        };

        let shared = Shared::new();
        let worker = Arc::clone(&shared);
        let path = path.to_owned();
        thread::Builder::new()
            .name("ordus-decode".into())
            .spawn(move || {
                let result = match kind {
                    Kind::Video => video::run_video(&path, max_size, &worker),
                    _ if animated => run_animation(&path, webp, max_size, &worker),
                    _ => run_still(&path, max_size, &worker),
                };
                if let Err(err) = result {
                    *lock(&worker.error) = Some(format!("{err:#}"));
                }
            })
            .context("avvio del thread di decodifica")?;
        Ok(Self { shared, animated })
    }

    /// `true` se il contenuto cambia nel tempo (GIF, video): una foto va disegnata una volta sola.
    pub fn is_animated(&self) -> bool {
        self.animated
    }

    /// Limita i frame pubblicati al secondo: un video a 60 fps non serve a 30 se lo sfondo è impostato così.
    pub fn set_min_frame_interval(&self, interval: Duration) {
        self.shared.min_interval_us.store(interval.as_micros() as u64, Ordering::Relaxed);
    }

    /// Restituisce al decoder il buffer di un frame già mostrato, perché lo riusi.
    pub fn recycle(&self, buffer: Vec<u8>) {
        self.shared.recycle(buffer);
    }

    /// Mette in pausa o riprende la decodifica: in pausa il thread dorme e non consuma CPU.
    pub fn set_paused(&self, paused: bool) {
        let mut control = lock(&self.shared.control);
        if control.paused != paused {
            control.paused = paused;
            self.shared.wake.notify_all();
        }
    }

    /// Il frame nuovo, se ce n'è uno dall'ultima chiamata.
    pub fn take_frame(&self) -> Option<Frame> {
        lock(&self.shared.frame).take()
    }

    /// L'errore che ha fermato la decodifica, se c'è stato.
    pub fn take_error(&self) -> Option<String> {
        lock(&self.shared.error).take()
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        lock(&self.shared.control).stop = true;
        self.shared.wake.notify_all();
    }
}

fn is_webp(path: &Path) -> bool {
    path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("webp"))
}

fn webp_is_animated(path: &Path) -> Result<bool> {
    let file = File::open(path).with_context(|| format!("apertura di {}", path.display()))?;
    let decoder = WebPDecoder::new(BufReader::new(file)).with_context(|| format!("lettura di {}", path.display()))?;
    Ok(decoder.has_animation())
}

fn run_still(path: &Path, max_size: (u32, u32), shared: &Shared) -> Result<()> {
    let image = fit_within(open_image(path)?, max_size).into_rgba8();
    shared.publish(Frame { width: image.width(), height: image.height(), rgba: image.into_raw() });
    Ok(())
}

fn animation_frames(path: &Path, webp: bool) -> Result<Frames<'static>> {
    let file = File::open(path).with_context(|| format!("apertura di {}", path.display()))?;
    let reader = BufReader::new(file);
    if webp {
        Ok(WebPDecoder::new(reader).with_context(|| format!("lettura di {}", path.display()))?.into_frames())
    } else {
        Ok(GifDecoder::new(reader).with_context(|| format!("lettura di {}", path.display()))?.into_frames())
    }
}

/// Ritardo di un fotogramma, con i valori troppo piccoli portati al valore usato dai browser.
fn frame_delay(delay: image::Delay) -> Duration {
    let (numer, denom) = delay.numer_denom_ms();
    let delay = Duration::from_secs_f64(f64::from(numer) / f64::from(denom.max(1)) / 1000.0);
    if delay < MIN_FRAME_DELAY { DEFAULT_FRAME_DELAY } else { delay }
}

/// Un giro dell'animazione. `None` se il player è stato fermato, altrimenti il numero di fotogrammi mostrati.
fn play_once(path: &Path, webp: bool, max_size: (u32, u32), shared: &Shared) -> Result<Option<usize>> {
    let mut shown = 0usize;
    for frame in animation_frames(path, webp)? {
        let frame = frame.context("decodifica di un fotogramma")?;
        let delay = frame_delay(frame.delay());
        let image = fit_frame(frame.into_buffer(), max_size);
        if !shared.publish(Frame { width: image.width(), height: image.height(), rgba: image.into_raw() }) {
            return Ok(None);
        }
        shown += 1;
        if !shared.sleep(delay) {
            return Ok(None);
        }
    }
    Ok(Some(shown))
}

/// Decodifica una GIF o un WebP animato un fotogramma alla volta, in loop. Non tiene mai in memoria
/// l'intera animazione: un frame 1080p pesa 8 MB e una GIF lunga ne ha centinaia.
fn run_animation(path: &Path, webp: bool, max_size: (u32, u32), shared: &Shared) -> Result<()> {
    let mut completed_loops = 0u32;
    let mut strikes = 0u32;
    loop {
        match play_once(path, webp, max_size, shared) {
            Ok(None) => return Ok(()),
            // Un'animazione con un solo fotogramma è un'immagine fissa: inutile ripeterla.
            Ok(Some(shown)) if shown <= 1 => return Ok(()),
            Ok(Some(_)) => {
                completed_loops += 1;
                strikes = 0;
            }
            Err(err) => {
                // Se l'animazione è già girata bene almeno una volta, un errore isolato (disco lento, file
                // toccato un istante) non deve fermare lo sfondo: si riprova prima di arrendersi.
                strikes += 1;
                if completed_loops == 0 || strikes > MAX_STRIKES {
                    return Err(err);
                }
                if !shared.sleep(RETRY_DELAY) {
                    return Ok(());
                }
            }
        }
    }
}

fn open_image(path: &Path) -> Result<DynamicImage> {
    ImageReader::open(path)
        .with_context(|| format!("apertura di {}", path.display()))?
        .with_guessed_format()
        .context("riconoscimento del formato")?
        .decode()
        .with_context(|| format!("decodifica di {}", path.display()))
}

/// Dimensione massima che sta in `max` mantenendo le proporzioni, senza mai ingrandire.
fn fit_size((width, height): (u32, u32), max: (u32, u32)) -> (u32, u32) {
    let scale = (f64::from(max.0) / f64::from(width)).min(f64::from(max.1) / f64::from(height)).min(1.0);
    (((f64::from(width) * scale).round() as u32).max(1), ((f64::from(height) * scale).round() as u32).max(1))
}

/// Riduce l'immagine per farla stare in `max`, mantenendo le proporzioni. Non la ingrandisce mai.
fn fit_within(image: DynamicImage, max: (u32, u32)) -> DynamicImage {
    let target = fit_size((image.width(), image.height()), max);
    if target == (image.width(), image.height()) {
        image
    } else {
        image.resize_exact(target.0, target.1, FilterType::Lanczos3)
    }
}

/// Come `fit_within` per un fotogramma di animazione: filtro più veloce, perché va ripetuto per ogni frame.
fn fit_frame(image: RgbaImage, max: (u32, u32)) -> RgbaImage {
    let target = fit_size((image.width(), image.height()), max);
    if target == (image.width(), image.height()) {
        image
    } else {
        image::imageops::resize(&image, target.0, target.1, FilterType::Triangle)
    }
}

/// Crea la miniatura JPEG di uno sfondo in `dest`.
pub fn create_thumbnail(source: &Path, kind: Kind, dest: &Path) -> Result<()> {
    match kind {
        // Per una GIF il decoder restituisce il primo fotogramma.
        Kind::Picture | Kind::Gif => {
            let thumbnail = open_image(source)?.resize_to_fill(THUMBNAIL_SIZE.0, THUMBNAIL_SIZE.1, FilterType::Triangle);
            thumbnail
                .to_rgb8()
                .save_with_format(dest, ImageFormat::Jpeg)
                .with_context(|| format!("scrittura di {}", dest.display()))
        }
        Kind::Video => {
            let frame = video::first_frame(source, (THUMBNAIL_SIZE.0 * 2, THUMBNAIL_SIZE.1 * 2))?;
            DynamicImage::ImageRgba8(frame)
                .resize_to_fill(THUMBNAIL_SIZE.0, THUMBNAIL_SIZE.1, FilterType::Triangle)
                .to_rgb8()
                .save_with_format(dest, ImageFormat::Jpeg)
                .with_context(|| format!("scrittura di {}", dest.display()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::codecs::gif::GifEncoder;
    use image::{Delay, Rgba};

    fn temp_path(name: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!("ordus_media_test_{}_{name}", std::process::id()))
    }

    fn temp_png(name: &str, width: u32, height: u32) -> std::path::PathBuf {
        let path = temp_path(name);
        RgbaImage::from_pixel(width, height, Rgba([200, 30, 60, 255])).save_with_format(&path, ImageFormat::Png).unwrap();
        path
    }

    /// GIF a tre fotogrammi di colore diverso, 100 ms ciascuno.
    fn temp_gif(name: &str, frames: u32) -> std::path::PathBuf {
        let path = temp_path(name);
        let mut encoder = GifEncoder::new(File::create(&path).unwrap());
        for i in 0..frames {
            let color = Rgba([(i * 80) as u8, 40, 200 - (i * 60) as u8, 255]);
            let frame = image::Frame::from_parts(RgbaImage::from_pixel(32, 18, color), 0, 0, Delay::from_numer_denom_ms(100, 1));
            encoder.encode_frame(frame).unwrap();
        }
        drop(encoder);
        path
    }

    fn wait_for_frame(player: &Player, timeout: Duration) -> Option<Frame> {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if let Some(frame) = player.take_frame() {
                return Some(frame);
            }
            thread::sleep(Duration::from_millis(5));
        }
        None
    }

    #[test]
    fn large_pictures_are_downscaled_keeping_aspect_ratio() {
        let path = temp_png("big.png", 400, 200);
        let player = Player::open(&path, Kind::Picture, (100, 100)).unwrap();
        let frame = wait_for_frame(&player, Duration::from_secs(5)).unwrap();
        std::fs::remove_file(path).unwrap();
        assert_eq!((frame.width, frame.height), (100, 50));
        assert_eq!(frame.rgba.len(), 100 * 50 * 4);
        assert!(!player.is_animated());
    }

    #[test]
    fn small_pictures_are_never_upscaled() {
        let path = temp_png("small.png", 40, 20);
        let player = Player::open(&path, Kind::Picture, (1000, 1000)).unwrap();
        let frame = wait_for_frame(&player, Duration::from_secs(5)).unwrap();
        std::fs::remove_file(path).unwrap();
        assert_eq!((frame.width, frame.height), (40, 20));
    }

    #[test]
    fn fit_size_keeps_aspect_and_never_grows() {
        assert_eq!(fit_size((400, 200), (100, 100)), (100, 50));
        assert_eq!(fit_size((40, 20), (1000, 1000)), (40, 20));
        assert_eq!(fit_size((1, 5000), (100, 100)), (1, 100));
    }

    #[test]
    fn thumbnail_has_the_expected_size() {
        let source = temp_png("thumb_src.png", 640, 640);
        let dest = temp_path("thumb.jpg");
        create_thumbnail(&source, Kind::Picture, &dest).unwrap();
        let thumbnail = image::open(&dest).unwrap();
        std::fs::remove_file(source).unwrap();
        std::fs::remove_file(dest).unwrap();
        assert_eq!((thumbnail.width(), thumbnail.height()), THUMBNAIL_SIZE);
    }

    #[test]
    fn missing_file_is_reported_by_the_player() {
        let player = Player::open(Path::new("C:\\non\\esiste.png"), Kind::Picture, (100, 100)).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        let error = loop {
            if let Some(error) = player.take_error() {
                break error;
            }
            assert!(Instant::now() < deadline, "nessun errore segnalato");
            thread::sleep(Duration::from_millis(10));
        };
        assert!(error.contains("non\\esiste.png"), "{error}");
        assert!(player.take_frame().is_none());
    }

    #[test]
    fn video_plays_in_a_loop_at_its_own_pace_and_pauses() {
        // 10 fotogrammi a 10 fps = 1 secondo di video.
        let path = video::tests::temp_video("player", 10, 10);
        let player = Player::open(&path, Kind::Video, (160, 90)).unwrap();
        assert!(player.is_animated());

        let first = wait_for_frame(&player, Duration::from_secs(10)).expect("primo frame");
        assert_eq!((first.width, first.height), (160, 90));
        player.recycle(first.rgba);

        // Oltre il secondo di durata: se il loop funziona arrivano più di 10 frame in circa 1,5 s.
        let start = Instant::now();
        let mut count = 0;
        while start.elapsed() < Duration::from_millis(1600) {
            if player.take_frame().is_some() {
                count += 1;
            }
            thread::sleep(Duration::from_millis(5));
        }
        assert!((12..=19).contains(&count), "frame visti in 1,6 s a 10 fps: {count}");

        player.set_paused(true);
        thread::sleep(Duration::from_millis(300));
        let _ = player.take_frame();
        thread::sleep(Duration::from_millis(500));
        assert!(player.take_frame().is_none(), "in pausa non devono arrivare frame");
        player.set_paused(false);
        assert!(wait_for_frame(&player, Duration::from_secs(2)).is_some(), "dopo la pausa i frame riprendono");
        drop(player);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn video_frame_rate_can_be_limited() {
        let path = video::tests::temp_video("limit", 20, 20);
        let player = Player::open(&path, Kind::Video, (160, 90)).unwrap();
        player.set_min_frame_interval(Duration::from_millis(200));
        let _ = wait_for_frame(&player, Duration::from_secs(10)).expect("primo frame");
        let start = Instant::now();
        let mut count = 0;
        while start.elapsed() < Duration::from_millis(1000) {
            if player.take_frame().is_some() {
                count += 1;
            }
            thread::sleep(Duration::from_millis(5));
        }
        drop(player);
        std::fs::remove_file(path).unwrap();
        // A 20 fps senza limite sarebbero circa 20; con un frame ogni 200 ms ne restano circa 5.
        assert!((3..=7).contains(&count), "frame pubblicati in 1 s: {count}");
    }

    #[test]
    fn video_thumbnail_has_the_expected_size() {
        let path = video::tests::temp_video("thumbnail", 5, 10);
        let dest = temp_path("video_thumb.jpg");
        create_thumbnail(&path, Kind::Video, &dest).unwrap();
        let thumbnail = image::open(&dest).unwrap();
        std::fs::remove_file(path).unwrap();
        std::fs::remove_file(dest).unwrap();
        assert_eq!((thumbnail.width(), thumbnail.height()), THUMBNAIL_SIZE);
    }

    #[test]
    fn broken_video_reports_an_error_through_the_player() {
        let path = temp_path("rotto.mp4");
        std::fs::write(&path, b"non e un video").unwrap();
        let player = Player::open(&path, Kind::Video, (100, 100)).unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        let error = loop {
            if let Some(error) = player.take_error() {
                break error;
            }
            assert!(Instant::now() < deadline, "nessun errore segnalato");
            thread::sleep(Duration::from_millis(20));
        };
        std::fs::remove_file(path).unwrap();
        assert!(error.contains("Windows non riesce ad aprire"), "{error}");
    }

    #[test]
    fn gif_plays_in_a_loop_and_pauses() {
        let path = temp_gif("anim.gif", 3);
        let player = Player::open(&path, Kind::Gif, (1000, 1000)).unwrap();
        assert!(player.is_animated());

        // 3 fotogrammi da 100 ms: in meno di 2 secondi se ne devono vedere più di 3, cioè il loop riparte.
        let mut colors = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(2);
        while colors.len() < 5 && Instant::now() < deadline {
            if let Some(frame) = player.take_frame() {
                colors.push((frame.width, frame.height, frame.rgba[0]));
            }
            thread::sleep(Duration::from_millis(5));
        }
        assert!(colors.len() >= 5, "fotogrammi visti: {}", colors.len());
        assert!(colors.iter().all(|&(w, h, _)| (w, h) == (32, 18)));
        assert!(colors.iter().any(|c| c.2 != colors[0].2), "il colore non cambia: i fotogrammi non avanzano");

        player.set_paused(true);
        thread::sleep(Duration::from_millis(250));
        let _ = player.take_frame();
        thread::sleep(Duration::from_millis(400));
        assert!(player.take_frame().is_none(), "in pausa non devono arrivare fotogrammi");

        player.set_paused(false);
        assert!(wait_for_frame(&player, Duration::from_secs(2)).is_some(), "dopo la pausa i fotogrammi riprendono");
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn single_frame_gif_is_published_once() {
        let path = temp_gif("single.gif", 1);
        let player = Player::open(&path, Kind::Gif, (1000, 1000)).unwrap();
        assert!(wait_for_frame(&player, Duration::from_secs(2)).is_some());
        thread::sleep(Duration::from_millis(350));
        assert!(player.take_frame().is_none());
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn dropping_the_player_stops_the_thread() {
        let path = temp_gif("drop.gif", 3);
        let player = Player::open(&path, Kind::Gif, (1000, 1000)).unwrap();
        let shared = Arc::clone(&player.shared);
        drop(player);
        // Il thread vede `stop` entro un ciclo di attesa e non pubblica più nulla.
        thread::sleep(Duration::from_millis(300));
        assert!(shared.is_stopped());
        *lock(&shared.frame) = None;
        thread::sleep(Duration::from_millis(300));
        assert!(lock(&shared.frame).is_none());
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn frame_delays_below_the_minimum_become_100ms() {
        assert_eq!(frame_delay(Delay::from_numer_denom_ms(0, 1)), DEFAULT_FRAME_DELAY);
        assert_eq!(frame_delay(Delay::from_numer_denom_ms(10, 1)), DEFAULT_FRAME_DELAY);
        assert_eq!(frame_delay(Delay::from_numer_denom_ms(40, 1)), Duration::from_millis(40));
    }
}
