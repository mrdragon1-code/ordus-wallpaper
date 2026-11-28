//! Parte Win32: finestra del wallpaper, aggancio dietro le icone del desktop, message loop.

use std::num::NonZeroIsize;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use raw_window_handle::{RawDisplayHandle, RawWindowHandle, Win32WindowHandle, WindowsDisplayHandle};
use windows::Win32::Foundation::{
    COLORREF, CloseHandle, ERROR_ALREADY_EXISTS, ERROR_CLASS_ALREADY_EXISTS, GetLastError, HANDLE, HWND, LPARAM, LRESULT,
    POINT, RECT, SetLastError, WIN32_ERROR, WPARAM,
};
use windows::Win32::Graphics::Gdi::ClientToScreen;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{CreateMutexW, OpenMutexW, SYNCHRONIZATION_ACCESS_RIGHTS};
use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext};
use windows::Win32::UI::WindowsAndMessaging::{
    CW_USEDEFAULT, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, EnumWindows, FindWindowExW,
    FindWindowW, GWL_EXSTYLE, GWL_STYLE, GWLP_USERDATA, GetClassNameW, GetClientRect, GetWindowLongPtrW, IDC_ARROW,
    IsWindow, LWA_ALPHA, LoadCursorW, MSG, MsgWaitForMultipleObjects, PM_REMOVE, PeekMessageW, PostQuitMessage,
    QS_ALLINPUT, RegisterClassW, SMTO_NORMAL, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOZORDER, SWP_SHOWWINDOW,
    SendMessageTimeoutW, SetLayeredWindowAttributes, WINDOW_LONG_PTR_INDEX,
    SetParent, SetWindowLongPtrW, SetWindowPos, TranslateMessage, WM_DESTROY, WM_ERASEBKGND, WM_QUIT, WNDCLASSW,
    WS_CHILD, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_OVERLAPPEDWINDOW, WS_POPUP, WS_VISIBLE,
};
use windows::core::{BOOL, w};

mod autostart;
mod system;

pub use autostart::set_autostart;
pub use system::{Monitor, PowerWatcher, ScreenRect, SystemState, covered_monitors, monitors, system_state};

const CLASS_NAME: windows::core::PCWSTR = w!("OrdusWallpaperWindow");
const INSTANCE_MUTEX: windows::core::PCWSTR = w!("Local\\OrdusWallpaper");
/// Diritto di accesso `SYNCHRONIZE`: basta per verificare che il mutex esista.
const SYNCHRONIZE: SYNCHRONIZATION_ACCESS_RIGHTS = SYNCHRONIZATION_ACCESS_RIGHTS(0x0010_0000);

/// Messaggio non documentato che chiede a Explorer di creare il WorkerW dietro le icone.
const MSG_SPAWN_WORKERW: u32 = 0x052C;

/// Gerarchia di finestre di Explorer in cui è stato agganciato il wallpaper.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layout {
    /// Windows 10 e Windows 11 prima della 24H2: figlio del WorkerW sopra quello delle icone.
    Classic,
    /// Windows 11 24H2+: `SHELLDLL_DefView` resta dentro Progman e il wallpaper è figlio di Progman.
    Win11,
}

pub struct Window {
    hwnd: HWND,
    /// Finestra di Explorer in cui è agganciato il wallpaper; `None` per una finestra normale.
    parent: Option<HWND>,
}

/// Impedisce di avviare due istanze del wallpaper; il mutex si rilascia alla chiusura del processo.
pub struct InstanceGuard(HANDLE);

impl Drop for InstanceGuard {
    fn drop(&mut self) {
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// `None` se un'altra istanza è già in esecuzione.
pub fn acquire_single_instance() -> Result<Option<InstanceGuard>> {
    let handle = unsafe { CreateMutexW(None, false, INSTANCE_MUTEX) }.context("creazione del mutex")?;
    if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        let _ = unsafe { CloseHandle(handle) };
        return Ok(None);
    }
    Ok(Some(InstanceGuard(handle)))
}

/// `true` se il processo dello sfondo è in esecuzione (controllato dalla finestra delle impostazioni).
pub fn is_instance_running() -> bool {
    match unsafe { OpenMutexW(SYNCHRONIZE, false, INSTANCE_MUTEX) } {
        Ok(handle) => {
            let _ = unsafe { CloseHandle(handle) };
            true
        }
        Err(_) => false,
    }
}

/// Da chiamare una sola volta all'avvio: coordinate in pixel fisici su ogni monitor.
pub fn init_process() {
    // Fallisce solo se la consapevolezza DPI è già impostata: in quel caso va bene com'è.
    let _ = unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
}

/// Svuota la coda dei messaggi. Restituisce `false` quando è arrivata la richiesta di uscita.
pub fn pump_messages() -> bool {
    let mut msg = MSG::default();
    while unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE) }.as_bool() {
        if msg.message == WM_QUIT {
            return false;
        }
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    true
}

/// Dorme fino a `timeout` o fino all'arrivo di un messaggio, senza consumare CPU.
pub fn wait_message(timeout: Duration) {
    let ms = timeout.as_millis().min(u32::MAX as u128 - 1) as u32;
    unsafe { MsgWaitForMultipleObjects(None, false, ms, QS_ALLINPUT) };
}

impl Window {
    /// Finestra normale, per provare lo shader senza toccare il desktop.
    pub fn new_windowed(title: &str, width: i32, height: i32) -> Result<Self> {
        let hinstance = register_class()?;
        let title: Vec<u16> = title.encode_utf16().chain([0]).collect();
        let hwnd = unsafe {
            CreateWindowExW(
                Default::default(),
                CLASS_NAME,
                windows::core::PCWSTR(title.as_ptr()),
                WS_OVERLAPPEDWINDOW | WS_VISIBLE,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                width,
                height,
                None,
                None,
                Some(hinstance),
                None,
            )
        }
        .context("creazione della finestra")?;
        // Solo la finestra normale chiude l'app quando l'utente la chiude (vedi `wnd_proc`).
        set_window_long(hwnd, GWLP_USERDATA, 1)?;
        Ok(Self { hwnd, parent: None })
    }

    /// Finestra agganciata dietro le icone del desktop.
    pub fn new_wallpaper() -> Result<(Self, Layout)> {
        let hinstance = register_class()?;
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                CLASS_NAME,
                w!("Ordus Wallpaper"),
                WS_POPUP,
                0,
                0,
                1,
                1,
                None,
                None,
                Some(hinstance),
                None,
            )
        }
        .context("creazione della finestra")?;

        let mut window = Self { hwnd, parent: None };
        // Se l'aggancio fallisce, `window` viene distrutta dal Drop.
        let (layout, parent) = attach_to_desktop(hwnd)?;
        window.parent = Some(parent);
        Ok((window, layout))
    }

    /// Dimensione dell'area client in pixel fisici.
    pub fn client_size(&self) -> (u32, u32) {
        client_size(self.hwnd)
    }

    /// Posizione dell'angolo in alto a sinistra dell'area client nello schermo virtuale.
    pub fn screen_origin(&self) -> (i32, i32) {
        let mut point = POINT::default();
        let _ = unsafe { ClientToScreen(self.hwnd, &mut point) };
        (point.x, point.y)
    }

    /// `false` se la finestra è stata distrutta, per esempio perché Explorer è stato riavviato.
    pub fn is_alive(&self) -> bool {
        unsafe { IsWindow(Some(self.hwnd)) }.as_bool()
    }

    /// Adatta il wallpaper alla finestra di Explorer dopo un cambio di risoluzione, DPI o monitor.
    pub fn fit_to_parent(&self) {
        let Some(parent) = self.parent else { return };
        let (width, height) = client_size(parent);
        if width > 0 && height > 0 && (width, height) != client_size(self.hwnd) {
            let _ = unsafe {
                SetWindowPos(self.hwnd, None, 0, 0, width as i32, height as i32, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE)
            };
        }
    }

    pub fn raw_handles(&self) -> (RawWindowHandle, RawDisplayHandle) {
        let hwnd = NonZeroIsize::new(self.hwnd.0 as isize).expect("HWND valido");
        (
            RawWindowHandle::Win32(Win32WindowHandle::new(hwnd)),
            RawDisplayHandle::Windows(WindowsDisplayHandle::new()),
        )
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        let _ = unsafe { DestroyWindow(self.hwnd) };
    }
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_DESTROY => {
            // La finestra del wallpaper può essere distrutta da Explorer o da un aggancio fallito:
            // in quel caso l'app non deve uscire.
            if unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } == 1 {
                unsafe { PostQuitMessage(0) };
            }
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

fn register_class() -> Result<windows::Win32::Foundation::HINSTANCE> {
    let hinstance = unsafe { GetModuleHandleW(None) }.context("GetModuleHandleW")?.into();
    let class = WNDCLASSW {
        lpfnWndProc: Some(wnd_proc),
        hInstance: hinstance,
        lpszClassName: CLASS_NAME,
        hCursor: unsafe { LoadCursorW(None, IDC_ARROW) }.unwrap_or_default(),
        ..Default::default()
    };
    if unsafe { RegisterClassW(&class) } == 0 && unsafe { GetLastError() } != ERROR_CLASS_ALREADY_EXISTS {
        bail!("registrazione della classe finestra fallita");
    }
    Ok(hinstance)
}

/// SetWindowLongPtrW restituisce 0 sia per un errore sia per un valore precedente nullo:
/// l'errore va distinto con GetLastError.
fn set_window_long(hwnd: HWND, index: WINDOW_LONG_PTR_INDEX, value: isize) -> Result<()> {
    unsafe { SetLastError(WIN32_ERROR(0)) };
    if unsafe { SetWindowLongPtrW(hwnd, index, value) } == 0 && unsafe { GetLastError() } != WIN32_ERROR(0) {
        bail!("SetWindowLongPtrW fallita");
    }
    Ok(())
}

fn client_size(hwnd: HWND) -> (u32, u32) {
    let mut rect = RECT::default();
    let _ = unsafe { GetClientRect(hwnd, &mut rect) };
    ((rect.right - rect.left).max(0) as u32, (rect.bottom - rect.top).max(0) as u32)
}

fn class_name(hwnd: HWND) -> String {
    let mut buf = [0u16; 64];
    let len = unsafe { GetClassNameW(hwnd, &mut buf) }.max(0) as usize;
    String::from_utf16_lossy(&buf[..len])
}

/// Cerca `SHELLDLL_DefView`. Restituisce (defview, finestra che lo contiene).
fn find_defview(progman: HWND) -> Option<(HWND, HWND)> {
    if let Ok(defview) = unsafe { FindWindowExW(Some(progman), None, w!("SHELLDLL_DefView"), None) } {
        return Some((defview, progman));
    }

    struct Search(Option<(HWND, HWND)>);
    unsafe extern "system" fn visit(top: HWND, lparam: LPARAM) -> BOOL {
        let search = unsafe { &mut *(lparam.0 as *mut Search) };
        match unsafe { FindWindowExW(Some(top), None, w!("SHELLDLL_DefView"), None) } {
            Ok(defview) => {
                search.0 = Some((defview, top));
                BOOL(0)
            }
            Err(_) => BOOL(1),
        }
    }
    let mut search = Search(None);
    // EnumWindows restituisce un errore quando il callback interrompe l'enumerazione: è atteso.
    let _ = unsafe { EnumWindows(Some(visit), LPARAM(&mut search as *mut Search as isize)) };
    search.0
}

fn attach_to_desktop(hwnd: HWND) -> Result<(Layout, HWND)> {
    let progman = unsafe { FindWindowW(w!("Progman"), None) }.context("finestra Progman non trovata")?;

    // Explorer crea il WorkerW dietro le icone solo dopo questo messaggio.
    for (wparam, lparam) in [(0xD, 1), (0, 0)] {
        unsafe {
            SendMessageTimeoutW(progman, MSG_SPAWN_WORKERW, WPARAM(wparam), LPARAM(lparam), SMTO_NORMAL, 1000, None);
        }
    }

    let (defview, host) = find_defview(progman).context("SHELLDLL_DefView non trovato")?;

    let (parent, layout) = if host == progman {
        (progman, Layout::Win11)
    } else {
        let workerw = unsafe { FindWindowExW(None, Some(host), w!("WorkerW"), None) }
            .context("WorkerW dietro le icone non trovato")?;
        (workerw, Layout::Classic)
    };

    let mut ex_style = unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) } as u32;
    if layout == Layout::Win11 {
        // In Progman le finestre figlie vengono disegnate solo se sono layered.
        ex_style |= WS_EX_LAYERED.0;
    }
    set_window_long(hwnd, GWL_EXSTYLE, ex_style as isize)?;
    if layout == Layout::Win11 {
        unsafe { SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA) }.context("SetLayeredWindowAttributes")?;
    }

    // Lo stile va cambiato prima di SetParent (vedi la documentazione di SetParent).
    let style = (unsafe { GetWindowLongPtrW(hwnd, GWL_STYLE) } as u32 & !WS_POPUP.0) | WS_CHILD.0 | WS_VISIBLE.0;
    set_window_long(hwnd, GWL_STYLE, style as isize)?;
    unsafe { SetParent(hwnd, Some(parent)) }.context("SetParent")?;

    let (width, height) = client_size(parent);
    // Win11: subito sotto DefView, quindi dietro le icone. Classic: in cima al WorkerW.
    let insert_after = (layout == Layout::Win11).then_some(defview);
    unsafe { SetWindowPos(hwnd, insert_after, 0, 0, width as i32, height as i32, SWP_NOACTIVATE | SWP_SHOWWINDOW) }
        .context("SetWindowPos")?;
    log::info!("agganciato al desktop ({layout:?})");
    Ok((layout, parent))
}

/// Scrive nel log l'albero di finestre di Explorer rilevante, per diagnosticare i layout nuovi.
pub fn dump_desktop_tree() {
    unsafe extern "system" fn visit(top: HWND, _: LPARAM) -> BOOL {
        let class = class_name(top);
        if class == "Progman" || class == "WorkerW" {
            log_window_tree(top, 0);
        }
        BOOL(1)
    }
    let _ = unsafe { EnumWindows(Some(visit), LPARAM(0)) };
}

fn log_window_tree(hwnd: HWND, depth: usize) {
    log::info!("{:indent$}{} {:?}", "", class_name(hwnd), hwnd.0, indent = depth * 2);
    let mut child = None;
    while let Ok(next) = unsafe { FindWindowExW(Some(hwnd), child, None, None) } {
        log_window_tree(next, depth + 1);
        child = Some(next);
    }
}
