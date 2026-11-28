//! Decodifica video con Media Foundation, già presente in Windows: nessuna DLL da distribuire.
//! Il lettore restituisce frame RGBA già ruotati (se il file lo richiede) e ridotti alla dimensione richiesta, senza audio.

use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use fast_image_resize::images::{Image, ImageRef};
use fast_image_resize::{FilterType, PixelType, ResizeAlg, ResizeOptions, Resizer};
use image::RgbaImage;
use windows::Win32::Media::MediaFoundation::{
    IMFSample, IMFSourceReader, MF_MT_DEFAULT_STRIDE, MF_MT_FRAME_SIZE, MF_MT_MAJOR_TYPE, MF_MT_MINIMUM_DISPLAY_APERTURE,
    MF_MT_SUBTYPE, MF_MT_VIDEO_ROTATION, MF_SOURCE_READER_ALL_STREAMS, MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING,
    MF_SOURCE_READER_FIRST_VIDEO_STREAM, MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED, MF_SOURCE_READERF_ENDOFSTREAM, MF_VERSION,
    MFCreateAttributes, MFCreateMediaType, MFCreateSourceReaderFromURL, MFMediaType_Video, MFSTARTUP_FULL, MFShutdown, MFStartup,
    MFVideoArea, MFVideoFormat_RGB32,
};
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
use windows::core::{GUID, HSTRING};

use crate::{Frame, Shared, fit_size};

/// Quanto un frame può arrivare in ritardo prima di riallineare l'orologio (pausa, CPU occupata).
const MAX_LAG: Duration = Duration::from_millis(250);
/// Per la miniatura si prende il frame a circa un secondo, per saltare eventuali schermate nere iniziali.
const THUMBNAIL_POSITION: Duration = Duration::from_secs(1);
const THUMBNAIL_MAX_FRAMES: usize = 90;
/// Errori di lettura consecutivi tollerati (ripartendo dall'inizio) prima di arrendersi.
const MAX_STRIKES: u32 = 3;
const RETRY_DELAY: Duration = Duration::from_millis(100);
/// Durata assunta per l'ultimo frame quando non si può ricavare dai timestamp.
const DEFAULT_FRAME_DURATION: Duration = Duration::from_millis(33);

/// Tiene attivi COM e Media Foundation sul thread corrente finché esiste.
struct MfSession;

impl MfSession {
    fn start() -> Result<Self> {
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED).ok().context("inizializzazione di COM")?;
            if let Err(err) = MFStartup(MF_VERSION, MFSTARTUP_FULL) {
                CoUninitialize();
                return Err(anyhow!(err)).context("avvio di Media Foundation");
            }
        }
        Ok(Self)
    }
}

impl Drop for MfSession {
    fn drop(&mut self) {
        unsafe {
            let _ = MFShutdown();
            CoUninitialize();
        }
    }
}

fn unpack(value: u64) -> (u32, u32) {
    ((value >> 32) as u32, value as u32)
}

fn unsupported(err: &windows::core::Error) -> anyhow::Error {
    anyhow!(
        "Windows non riesce ad aprire questo video ({}). Usa un MP4 H.264: HEVC, AV1 e VP9 richiedono le estensioni video dello Store.",
        err.message().trim()
    )
}

/// Ruota in senso orario di `degrees` (90, 180 o 270) un'immagine RGBA `width` x `height`.
/// Con 90 e 270 il risultato è `height` x `width`.
fn rotate_rgba(src: &[u8], width: usize, height: usize, degrees: u32, dst: &mut Vec<u8>) {
    dst.resize(width * height * 4, 0);
    let (src_pixels, _) = src.as_chunks::<4>();
    let (dst_pixels, _) = dst.as_chunks_mut::<4>();
    for y in 0..height {
        for x in 0..width {
            let target = match degrees {
                90 => x * height + (height - 1 - y),
                180 => (height - 1 - y) * width + (width - 1 - x),
                270 => (width - 1 - x) * height + y,
                _ => y * width + x,
            };
            dst_pixels[target] = src_pixels[y * width + x];
        }
    }
}

/// Esito della lettura di un campione dal file.
pub enum Next {
    Frame { timestamp: Duration, sample: IMFSample },
    EndOfStream,
    /// Nessun frame in questa lettura (per esempio un buco nel flusso): basta riprovare.
    Skipped,
}

/// Esito di `VideoReader::read`, che legge e converte in un colpo solo.
pub enum Read {
    Frame { timestamp: Duration },
    EndOfStream,
    Skipped,
}

pub struct VideoReader {
    reader: IMFSourceReader,
    /// Dimensione dei frame decodificati, comprese le righe e le colonne di riempimento dei codec.
    width: u32,
    height: u32,
    /// Parte visibile del frame decodificato: (x, y, larghezza, altezza).
    crop: (u32, u32, u32, u32),
    /// Rotazione oraria da applicare per mostrare il video dritto: 0, 90, 180 o 270 gradi.
    rotation: u32,
    /// Dimensione dei frame restituiti: la parte visibile, ruotata e ridotta per stare in `max_size`.
    out_size: (u32, u32),
    max_size: (u32, u32),
    /// Byte per riga nel buffer, in valore assoluto.
    stride: usize,
    /// Le righe sono in ordine inverso (dal basso verso l'alto): vale per l'RGB in memoria di sistema.
    bottom_up: bool,
    /// Frame decodificato a piena dimensione, prima di ruotarlo o ridurlo.
    scratch: Vec<u8>,
    /// Frame ruotato, quando va anche ridotto.
    scratch_turned: Vec<u8>,
    resizer: Resizer,
    // Dichiarata per ultima: viene rilasciata dopo il lettore, prima di spegnere Media Foundation.
    _session: MfSession,
}

impl VideoReader {
    /// Apre `path` e chiede frame RGB32. I frame restituiti vengono ridotti per stare in `max_size`.
    pub fn open(path: &Path, max_size: (u32, u32)) -> Result<Self> {
        let session = MfSession::start()?;
        let video = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
        let (reader, rotation) = unsafe {
            let mut attributes = None;
            MFCreateAttributes(&mut attributes, 1).context("attributi del lettore")?;
            let attributes = attributes.context("attributi del lettore")?;
            // Conversione dei colori in RGB32 a carico di Windows. Il ridimensionamento no: il convertitore
            // non lo fa e, se gli si chiede una dimensione diversa, restituisce frame con righe di riempimento.
            attributes.SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1).context("attributi del lettore")?;
            // Il percorso passa come UTF-16 puro: la conversione in stringa UTF-8 rovinerebbe i nomi non Unicode.
            let wide: Vec<u16> = path.as_os_str().encode_wide().collect();
            let url = HSTRING::from_wide(&wide);
            let reader = MFCreateSourceReaderFromURL(&url, &attributes).map_err(|err| unsupported(&err))?;

            // Solo il video: l'audio non viene decodificato.
            reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false).context("selezione dei flussi")?;
            reader.SetStreamSelection(video, true).map_err(|_| anyhow!("il file non contiene un flusso video"))?;

            let native = reader.GetNativeMediaType(video, 0).map_err(|err| unsupported(&err))?;
            let native_size = native.GetUINT64(&MF_MT_FRAME_SIZE).map_err(|err| unsupported(&err))?;
            // I video girati con il telefono in verticale sono salvati orizzontali con un'etichetta di
            // rotazione, che indica di quanto il contenuto è stato ruotato in senso antiorario. Il lettore
            // non la applica: per mostrarlo dritto si ruota in senso orario di altrettanto.
            let rotation = native.GetUINT32(&MF_MT_VIDEO_ROTATION).map_or(0, |value| value % 360);
            let rotation = if matches!(rotation, 90 | 180 | 270) { rotation } else { 0 };
            let target = MFCreateMediaType().context("tipo di uscita")?;
            target.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video).context("tipo di uscita")?;
            target.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32).context("tipo di uscita")?;
            target.SetUINT64(&MF_MT_FRAME_SIZE, native_size).context("tipo di uscita")?;
            reader.SetCurrentMediaType(video, None, &target).map_err(|err| unsupported(&err))?;
            (reader, rotation)
        };

        let mut this = Self {
            reader,
            width: 0,
            height: 0,
            crop: (0, 0, 0, 0),
            rotation,
            out_size: (0, 0),
            max_size,
            stride: 0,
            bottom_up: false,
            scratch: Vec::new(),
            scratch_turned: Vec::new(),
            resizer: Resizer::new(),
            _session: session,
        };
        this.refresh_format()?;
        Ok(this)
    }

    /// Dimensione dei frame restituiti.
    pub fn size(&self) -> (u32, u32) {
        self.out_size
    }

    /// Dimensione della parte visibile dopo l'eventuale rotazione, prima della riduzione.
    fn turned_size(&self) -> (u32, u32) {
        let (_, _, width, height) = self.crop;
        if matches!(self.rotation, 90 | 270) { (height, width) } else { (width, height) }
    }

    /// Rilegge dimensione e organizzazione delle righe del formato di uscita corrente.
    fn refresh_format(&mut self) -> Result<()> {
        let video = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
        unsafe {
            let current = self.reader.GetCurrentMediaType(video).context("formato di uscita")?;
            let (width, height) = unpack(current.GetUINT64(&MF_MT_FRAME_SIZE).context("dimensione del video")?);
            // Passo negativo = righe dal basso verso l'alto. Se manca, per l'RGB32 vale quest'ultimo caso.
            let stride = current.GetUINT32(&MF_MT_DEFAULT_STRIDE).map_or(-((width * 4) as i32), |s| s as i32);
            self.width = width;
            self.height = height;
            self.stride = stride.unsigned_abs() as usize;
            self.bottom_up = stride < 0;

            // I codec producono frame con righe e colonne di riempimento (per esempio 1088 invece di 1080):
            // la parte da mostrare è indicata dall'apertura di visualizzazione.
            let mut area = MFVideoArea::default();
            let bytes = std::slice::from_raw_parts_mut((&mut area as *mut MFVideoArea).cast::<u8>(), size_of::<MFVideoArea>());
            let aperture = current.GetBlob(&MF_MT_MINIMUM_DISPLAY_APERTURE, bytes, None).ok().and_then(|()| {
                let (x, y) = (area.OffsetX.value.max(0) as u32, area.OffsetY.value.max(0) as u32);
                let (w, h) = (area.Area.cx.max(0) as u32, area.Area.cy.max(0) as u32);
                (w > 0 && h > 0 && x + w <= width && y + h <= height).then_some((x, y, w, h))
            });
            self.crop = aperture.unwrap_or((0, 0, width, height));
        }
        anyhow::ensure!(self.width > 0 && self.height > 0, "dimensioni del video non valide");
        self.out_size = fit_size(self.turned_size(), self.max_size);
        Ok(())
    }

    /// Legge il prossimo campione dal file, senza convertirlo: serve per decidere se mostrarlo.
    pub fn next_sample(&mut self) -> Result<Next> {
        let video = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
        let mut flags = 0u32;
        let mut timestamp = 0i64;
        let mut sample = None;
        unsafe {
            self.reader
                .ReadSample(video, 0, None, Some(&mut flags), Some(&mut timestamp), Some(&mut sample))
                .context("lettura di un fotogramma")?;
        }
        let flags = flags as i32;
        if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 != 0 {
            return Ok(Next::EndOfStream);
        }
        if flags & MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED.0 != 0 {
            self.refresh_format()?;
        }
        Ok(match sample {
            Some(sample) => Next::Frame { timestamp: Duration::from_nanos(timestamp.max(0) as u64 * 100), sample },
            None => Next::Skipped,
        })
    }

    /// Converte un campione in RGBA dentro `out` (il buffer viene riusato), ruotandolo e riducendolo se serve.
    pub fn convert_sample(&mut self, sample: &IMFSample, out: &mut Vec<u8>) -> Result<()> {
        unsafe {
            let buffer = sample.ConvertToContiguousBuffer().context("buffer del fotogramma")?;
            let mut data = std::ptr::null_mut();
            let mut length = 0u32;
            buffer.Lock(&mut data, None, Some(&mut length)).context("accesso al fotogramma")?;
            let source = std::slice::from_raw_parts(data, length as usize);
            let result = self.convert(source, out);
            let _ = buffer.Unlock();
            result
        }
    }

    /// Legge il prossimo frame e lo converte in un colpo solo.
    pub fn read(&mut self, out: &mut Vec<u8>) -> Result<Read> {
        match self.next_sample()? {
            Next::EndOfStream => Ok(Read::EndOfStream),
            Next::Skipped => Ok(Read::Skipped),
            Next::Frame { timestamp, sample } => {
                self.convert_sample(&sample, out)?;
                Ok(Read::Frame { timestamp })
            }
        }
    }

    /// Porta il buffer del decoder in `out` come RGBA della dimensione di uscita.
    fn convert(&mut self, source: &[u8], out: &mut Vec<u8>) -> Result<()> {
        let rotate = self.rotation != 0;
        let scale = self.out_size != self.turned_size();
        if !rotate && !scale {
            return self.copy_rgba(source, out);
        }
        let mut full = std::mem::take(&mut self.scratch);
        let mut turned = std::mem::take(&mut self.scratch_turned);
        let result = self.convert_stages(source, &mut full, &mut turned, out, rotate, scale);
        self.scratch = full;
        self.scratch_turned = turned;
        result
    }

    fn convert_stages(
        &mut self,
        source: &[u8],
        full: &mut Vec<u8>,
        turned: &mut Vec<u8>,
        out: &mut Vec<u8>,
        rotate: bool,
        scale: bool,
    ) -> Result<()> {
        let (width, height) = {
            let (_, _, width, height) = self.crop;
            (width, height)
        };
        self.copy_rgba(source, full)?;
        if rotate && !scale {
            // Senza riduzione la rotazione scrive direttamente nel risultato.
            rotate_rgba(full, width as usize, height as usize, self.rotation, out);
            return Ok(());
        }
        let (stage, stage_size): (&[u8], (u32, u32)) = if rotate {
            rotate_rgba(full, width as usize, height as usize, self.rotation, turned);
            (turned, self.turned_size())
        } else {
            (full, (width, height))
        };
        // Il decoder non sa ridurre: si riduce con un ridimensionatore SIMD.
        let (out_width, out_height) = self.out_size;
        out.resize(out_width as usize * out_height as usize * 4, 0);
        let from = ImageRef::new(stage_size.0, stage_size.1, stage, PixelType::U8x4).context("frame di partenza")?;
        let mut to = Image::from_slice_u8(out_width, out_height, out, PixelType::U8x4).context("frame ridotto")?;
        // L'alfa è sempre opaca: niente premoltiplicazione.
        let options = ResizeOptions::new().resize_alg(ResizeAlg::Convolution(FilterType::Bilinear)).use_alpha(false);
        self.resizer.resize(&from, &mut to, &options).context("riduzione del fotogramma")
    }

    /// Converte la parte visibile di un buffer BGRX in RGBA con le righe nell'ordine giusto,
    /// scartando il riempimento a destra e in basso.
    fn copy_rgba(&self, source: &[u8], out: &mut Vec<u8>) -> Result<()> {
        let (coded_width, coded_height) = (self.width as usize, self.height as usize);
        let (crop_x, crop_y, width, height) = (self.crop.0 as usize, self.crop.1 as usize, self.crop.2 as usize, self.crop.3 as usize);
        let row_bytes = width * 4;
        anyhow::ensure!(
            self.stride >= coded_width * 4 && source.len() >= (coded_height - 1) * self.stride + coded_width * 4,
            "il fotogramma è più piccolo del previsto"
        );
        out.resize(row_bytes * height, 0);
        for y in 0..height {
            let coded_y = crop_y + y;
            let source_row = if self.bottom_up { coded_height - 1 - coded_y } else { coded_y };
            let start = source_row * self.stride + crop_x * 4;
            let row = &source[start..start + row_bytes];
            let (dst_pixels, _) = out[y * row_bytes..(y + 1) * row_bytes].as_chunks_mut::<4>();
            let (src_pixels, _) = row.as_chunks::<4>();
            for (dst, src) in dst_pixels.iter_mut().zip(src_pixels) {
                // L'RGB32 di Windows è B, G, R, X: il quarto byte non è un'alfa valida.
                *dst = [src[2], src[1], src[0], 255];
            }
        }
        Ok(())
    }

    /// Torna all'inizio del video, per il loop.
    pub fn rewind(&mut self) -> Result<()> {
        unsafe { self.reader.SetCurrentPosition(&GUID::zeroed(), &PROPVARIANT::from(0i64)) }.context("ritorno all'inizio del video")
    }
}

/// Riproduce `path` in loop, un frame alla volta e al ritmo del video, finché il player non viene fermato.
pub fn run_video(path: &Path, max_size: (u32, u32), shared: &Shared) -> Result<()> {
    let mut reader = VideoReader::open(path, max_size)?;
    // Coppia (istante reale, timestamp del video) di riferimento per sincronizzare la riproduzione.
    let mut clock: Option<(Instant, Duration)> = None;
    let mut last_published: Option<Instant> = None;
    let mut frames_since_rewind = 0usize;
    let mut previous_timestamp: Option<Duration> = None;
    let mut frame_duration = DEFAULT_FRAME_DURATION;
    let mut strikes = 0u32;

    loop {
        // In pausa il thread resta qui, senza decodificare.
        if !shared.sleep(Duration::ZERO) {
            return Ok(());
        }
        let (timestamp, sample) = match reader.next_sample() {
            Ok(Next::Frame { timestamp, sample }) => (timestamp, sample),
            Ok(Next::Skipped) => continue,
            Ok(Next::EndOfStream) => {
                anyhow::ensure!(frames_since_rewind > 0, "il video non contiene fotogrammi");
                // L'ultimo frame dura quanto gli altri: senza questa attesa il loop sarebbe più corto del video.
                if !shared.sleep(frame_duration.min(Duration::from_millis(500))) {
                    return Ok(());
                }
                reader.rewind()?;
                clock = None;
                frames_since_rewind = 0;
                previous_timestamp = None;
                continue;
            }
            Err(err) => {
                // Un errore isolato non deve fermare lo sfondo: si riparte dall'inizio, poi ci si arrende.
                strikes += 1;
                if strikes > MAX_STRIKES {
                    return Err(err);
                }
                if !shared.sleep(RETRY_DELAY) {
                    return Ok(());
                }
                reader.rewind().ok();
                clock = None;
                frames_since_rewind = 0;
                previous_timestamp = None;
                continue;
            }
        };

        frames_since_rewind += 1;
        if let Some(previous) = previous_timestamp.filter(|previous| timestamp > *previous) {
            frame_duration = timestamp - previous;
        }
        previous_timestamp = Some(timestamp);

        let now = Instant::now();
        let (start, first) = *clock.get_or_insert((now, timestamp));
        let due = start + timestamp.saturating_sub(first);
        if due > now {
            if !shared.sleep(due - now) {
                return Ok(());
            }
        } else if now - due > MAX_LAG {
            clock = Some((now, timestamp));
        }

        // Se il video ha più fotogrammi al secondo di quelli richiesti, i frame in eccesso si scartano
        // senza nemmeno convertirli. Il confronto ha un 10% di tolleranza: senza, il ritardo variabile
        // dello sleep farebbe scartare frame a caso quando il limite coincide con il ritmo del video.
        let wanted = last_published.is_none_or(|t| t.elapsed() >= shared.min_frame_interval().mul_f64(0.9));
        if !wanted {
            continue;
        }
        let mut rgba = shared.take_spare();
        match reader.convert_sample(&sample, &mut rgba) {
            Ok(()) => {
                strikes = 0;
                last_published = Some(Instant::now());
                let (width, height) = reader.size();
                if !shared.publish(Frame { width, height, rgba }) {
                    return Ok(());
                }
            }
            Err(err) => {
                strikes += 1;
                if strikes > MAX_STRIKES {
                    return Err(err);
                }
            }
        }
    }
}

/// Un frame del video a circa un secondo dall'inizio (o l'ultimo, se è più breve), per la miniatura.
pub fn first_frame(path: &Path, max_size: (u32, u32)) -> Result<RgbaImage> {
    let mut reader = VideoReader::open(path, max_size)?;
    let mut rgba = Vec::new();
    let mut have_frame = false;
    for _ in 0..THUMBNAIL_MAX_FRAMES {
        match reader.read(&mut rgba)? {
            Read::EndOfStream => break,
            Read::Skipped => {}
            Read::Frame { timestamp } => {
                have_frame = true;
                if timestamp >= THUMBNAIL_POSITION {
                    break;
                }
            }
        }
    }
    if !have_frame {
        bail!("il video non contiene fotogrammi");
    }
    let (width, height) = reader.size();
    RgbaImage::from_raw(width, height, rgba).context("fotogramma non valido")
}

#[cfg(test)]
pub(crate) mod tests {
    use std::path::PathBuf;

    use windows::Win32::Media::MediaFoundation::{
        MF_MT_AVG_BITRATE, MF_MT_FRAME_RATE, MF_MT_INTERLACE_MODE, MF_MT_PIXEL_ASPECT_RATIO, MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS,
        MFCreateMemoryBuffer, MFCreateSample, MFCreateSinkWriterFromURL, MFVideoFormat_H264, MFVideoInterlace_Progressive,
    };

    use super::*;

    fn pack(width: u32, height: u32) -> u64 {
        (u64::from(width) << 32) | u64::from(height)
    }

    /// Scrive un MP4 H.264 con la metà alta rossa e quella bassa blu, per controllare colori e orientamento.
    pub(crate) fn write_test_video(path: &Path, width: u32, height: u32, frames: u32, fps: u32) -> Result<()> {
        let _session = MfSession::start()?;
        unsafe {
            let mut attributes = None;
            MFCreateAttributes(&mut attributes, 1)?;
            let attributes = attributes.context("attributi")?;
            // Encoder software: stesso risultato su qualsiasi PC di prova.
            attributes.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 0)?;
            let writer = MFCreateSinkWriterFromURL(&HSTRING::from(path.to_string_lossy().as_ref()), None, &attributes)?;

            let output = MFCreateMediaType()?;
            output.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            output.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)?;
            output.SetUINT32(&MF_MT_AVG_BITRATE, 800_000)?;
            output.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            output.SetUINT64(&MF_MT_FRAME_SIZE, pack(width, height))?;
            output.SetUINT64(&MF_MT_FRAME_RATE, pack(fps, 1))?;
            output.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack(1, 1))?;
            let stream = writer.AddStream(&output)?;

            let input = MFCreateMediaType()?;
            input.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            input.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)?;
            input.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            input.SetUINT64(&MF_MT_FRAME_SIZE, pack(width, height))?;
            input.SetUINT64(&MF_MT_FRAME_RATE, pack(fps, 1))?;
            input.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack(1, 1))?;
            // Passo positivo: righe dall'alto verso il basso.
            input.SetUINT32(&MF_MT_DEFAULT_STRIDE, width * 4)?;
            writer.SetInputMediaType(stream, &input, None)?;
            writer.BeginWriting()?;

            let frame_duration = 10_000_000 / i64::from(fps);
            for i in 0..frames {
                let size = width * height * 4;
                let buffer = MFCreateMemoryBuffer(size)?;
                let mut data = std::ptr::null_mut();
                buffer.Lock(&mut data, None, None)?;
                let pixels = std::slice::from_raw_parts_mut(data, size as usize);
                for (index, pixel) in pixels.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                    let y = index as u32 / width;
                    // B, G, R, X
                    *pixel = if y < height / 2 { [40, 40, 255, 0] } else { [255, 40, 40, 0] };
                }
                buffer.Unlock()?;
                buffer.SetCurrentLength(size)?;
                let sample = MFCreateSample()?;
                sample.AddBuffer(&buffer)?;
                sample.SetSampleTime(i64::from(i) * frame_duration)?;
                sample.SetSampleDuration(frame_duration)?;
                writer.WriteSample(stream, &sample)?;
            }
            writer.Finalize()?;
        }
        Ok(())
    }

    pub(crate) fn temp_video(name: &str, frames: u32, fps: u32) -> PathBuf {
        let path = std::env::temp_dir().join(format!("ordus_video_test_{}_{name}.mp4", std::process::id()));
        write_test_video(&path, 320, 180, frames, fps).expect("creazione del video di prova");
        path
    }

    #[test]
    fn decodes_colors_and_orientation_correctly() {
        let path = temp_video("colors", 10, 10);
        let mut reader = VideoReader::open(&path, (1000, 1000)).unwrap();
        assert_eq!(reader.size(), (320, 180));
        let mut rgba = Vec::new();
        assert!(matches!(reader.read(&mut rgba).unwrap(), Read::Frame { .. }));
        let pixel = |x: usize, y: usize| &rgba[(y * 320 + x) * 4..(y * 320 + x) * 4 + 4];
        let top = pixel(160, 20);
        let bottom = pixel(160, 160);
        std::fs::remove_file(path).unwrap();
        // Alto rosso, basso blu: se i colori o le righe fossero invertiti il test fallirebbe.
        assert!(top[0] > 150 && top[2] < 120, "alto non rosso: {top:?}");
        assert!(bottom[2] > 150 && bottom[0] < 120, "basso non blu: {bottom:?}");
        assert_eq!(top[3], 255);
    }

    #[test]
    fn reaches_the_end_and_rewinds() {
        let path = temp_video("rewind", 5, 10);
        let mut reader = VideoReader::open(&path, (1000, 1000)).unwrap();
        let mut rgba = Vec::new();
        let mut count = 0;
        loop {
            match reader.read(&mut rgba).unwrap() {
                Read::Frame { .. } => count += 1,
                Read::EndOfStream => break,
                Read::Skipped => {}
            }
        }
        assert_eq!(count, 5);
        reader.rewind().unwrap();
        assert!(matches!(reader.read(&mut rgba).unwrap(), Read::Frame { .. }), "dopo il riavvolgimento il video riparte");
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn frames_are_scaled_down_to_the_requested_size() {
        let path = temp_video("scaled", 5, 10);
        let mut reader = VideoReader::open(&path, (160, 90)).unwrap();
        assert_eq!(reader.size(), (160, 90));
        let mut rgba = Vec::new();
        assert!(matches!(reader.read(&mut rgba).unwrap(), Read::Frame { .. }));
        assert_eq!(rgba.len(), 160 * 90 * 4);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn first_frame_makes_a_picture() {
        let path = temp_video("thumb", 5, 10);
        let image = first_frame(&path, (160, 90)).unwrap();
        std::fs::remove_file(path).unwrap();
        assert_eq!((image.width(), image.height()), (160, 90));
    }

    #[test]
    fn broken_files_give_a_clear_error() {
        let path = std::env::temp_dir().join(format!("ordus_video_test_{}_rotto.mp4", std::process::id()));
        std::fs::write(&path, b"questo non e un video").unwrap();
        let err = VideoReader::open(&path, (100, 100)).err().expect("il file non è un video");
        std::fs::remove_file(path).unwrap();
        assert!(format!("{err:#}").contains("Windows non riesce ad aprire"), "{err:#}");
    }

    #[test]
    fn rotate_rgba_turns_clockwise() {
        // Immagine 3x2: riga alta A B C, riga bassa D E F (un pixel per lettera, canale rosso).
        let pixel = |v: u8| [v, 0, 0, 255];
        let src: Vec<u8> = b"ABCDEF".iter().copied().flat_map(pixel).collect();
        let red = |image: &[u8]| image.as_chunks::<4>().0.iter().map(|p| p[0] as char).collect::<String>();
        let mut out = Vec::new();

        rotate_rgba(&src, 3, 2, 90, &mut out);
        assert_eq!(red(&out), "DAEBFC", "90 gradi orari: 2 colonne, 3 righe");
        rotate_rgba(&src, 3, 2, 180, &mut out);
        assert_eq!(red(&out), "FEDCBA");
        rotate_rgba(&src, 3, 2, 270, &mut out);
        assert_eq!(red(&out), "CFBEAD", "270 gradi orari = 90 antiorari");
    }
}