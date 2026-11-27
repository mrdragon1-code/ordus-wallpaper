//! Stato del sistema che decide se il wallpaper deve disegnare: monitor, finestre che coprono il desktop,
//! app a schermo intero, sessione bloccata, schermo spento, batteria.

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Context, Result};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
use windows::Win32::Graphics::Gdi::{EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Power::{
    GetSystemPowerStatus, HPOWERNOTIFY, POWERBROADCAST_SETTING,
    RegisterPowerSettingNotification, SYSTEM_POWER_STATUS, UnregisterPowerSettingNotification,
};
use windows::Win32::System::SystemServices::GUID_CONSOLE_DISPLAY_STATE;
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::Shell::{
    QUNS_BUSY, QUNS_NOT_PRESENT, QUNS_PRESENTATION_MODE, QUNS_RUNNING_D3D_FULL_SCREEN, SHQueryUserNotificationState,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DEVICE_NOTIFY_WINDOW_HANDLE, DefWindowProcW, DestroyWindow, EnumWindows, GWL_EXSTYLE,
    GetClassNameW, GetWindowLongPtrW, GetWindowRect, GetWindowThreadProcessId, IsIconic, IsWindowVisible,
    PBT_POWERSETTINGCHANGE, RegisterClassW, WINDOW_EX_STYLE, WINDOW_STYLE, WM_POWERBROADCAST, WNDCLASSW,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT,
};
use windows::core::{BOOL, w};

/// Rettangolo in coordinate dello schermo virtuale (pixel fisici).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ScreenRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl ScreenRect {
    pub fn width(&self) -> i32 {
        self.right - self.left
    }

    pub fn height(&self) -> i32 {
        self.bottom - self.top
    }

    fn contains(&self, other: &ScreenRect) -> bool {
        self.left <= other.left && self.top <= other.top && self.right >= other.right && self.bottom >= other.bottom
    }
}

impl From<RECT> for ScreenRect {
    fn from(r: RECT) -> Self {
        Self { left: r.left, top: r.top, right: r.right, bottom: r.bottom }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Monitor {
    /// Area intera del monitor.
    pub bounds: ScreenRect,
    /// Area senza la barra delle applicazioni: quella occupata da una finestra massimizzata.
    pub work: ScreenRect,
}

/// Monitor collegati, in coordinate dello schermo virtuale.
pub fn monitors() -> Vec<Monitor> {
    unsafe extern "system" fn visit(hmonitor: HMONITOR, _: HDC, _: *mut RECT, lparam: LPARAM) -> BOOL {
        let list = unsafe { &mut *(lparam.0 as *mut Vec<Monitor>) };
        let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        if unsafe { GetMonitorInfoW(hmonitor, &mut info) }.as_bool() {
            list.push(Monitor { bounds: info.rcMonitor.into(), work: info.rcWork.into() });
        }
        BOOL(1)
    }
    let mut list: Vec<Monitor> = Vec::new();
    let _ = unsafe { EnumDisplayMonitors(None, None, Some(visit), LPARAM(&mut list as *mut Vec<Monitor> as isize)) };
    list
}

/// Per ogni monitor, `true` se una finestra normale ne copre tutta l'area di lavoro (desktop non visibile).
pub fn covered_monitors(monitors: &[Monitor]) -> Vec<bool> {
    struct Collect {
        own_pid: u32,
        rects: Vec<ScreenRect>,
    }

    unsafe extern "system" fn visit(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let collect = unsafe { &mut *(lparam.0 as *mut Collect) };
        let skip = BOOL(1);

        if !unsafe { IsWindowVisible(hwnd) }.as_bool() || unsafe { IsIconic(hwnd) }.as_bool() {
            return skip;
        }
        // Overlay trasparenti, tooltip e finestre senza focus (driver, piattaforme di gioco) non coprono il desktop.
        let ex_style = unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) } as u32;
        if ex_style & (WS_EX_TOOLWINDOW.0 | WS_EX_TRANSPARENT.0 | WS_EX_NOACTIVATE.0) != 0 {
            return skip;
        }
        // Finestre "cloaked": su un altro desktop virtuale o app UWP sospese.
        let mut cloaked = 0u32;
        let _ = unsafe {
            DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, &mut cloaked as *mut u32 as *mut c_void, size_of::<u32>() as u32)
        };
        if cloaked != 0 {
            return skip;
        }
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
        if pid == collect.own_pid {
            return skip;
        }
        let mut class = [0u16; 32];
        let len = unsafe { GetClassNameW(hwnd, &mut class) }.max(0) as usize;
        let class = String::from_utf16_lossy(&class[..len]);
        if matches!(class.as_str(), "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd") {
            return skip;
        }
        let mut rect = RECT::default();
        if unsafe { GetWindowRect(hwnd, &mut rect) }.is_ok() {
            collect.rects.push(rect.into());
        }
        skip
    }

    let mut collect = Collect { own_pid: unsafe { GetCurrentProcessId() }, rects: Vec::new() };
    let _ = unsafe { EnumWindows(Some(visit), LPARAM(&mut collect as *mut Collect as isize)) };
    monitors.iter().map(|m| collect.rects.iter().any(|r| r.contains(&m.work))).collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SystemState {
    /// App a schermo intero, gioco Direct3D a schermo intero o modalitÃ  presentazione.
    pub fullscreen_app: bool,
    /// Sessione bloccata, screen saver o cambio utente in corso.
    pub session_locked: bool,
    pub display_off: bool,
    pub on_battery: bool,
}

pub fn system_state() -> SystemState {
    let mut state = SystemState { display_off: DISPLAY_OFF.load(Ordering::Relaxed), ..Default::default() };

    if let Ok(notification) = unsafe { SHQueryUserNotificationState() } {
        state.fullscreen_app = matches!(notification, QUNS_BUSY | QUNS_RUNNING_D3D_FULL_SCREEN | QUNS_PRESENTATION_MODE);
        state.session_locked = notification == QUNS_NOT_PRESENT;
    }

    let mut power = SYSTEM_POWER_STATUS::default();
    // ACLineStatus: 0 = a batteria, 1 = alimentazione di rete, 255 = sconosciuto.
    state.on_battery = unsafe { GetSystemPowerStatus(&mut power) }.is_ok() && power.ACLineStatus == 0;
    state
}

static DISPLAY_OFF: AtomicBool = AtomicBool::new(false);

unsafe extern "system" fn power_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if msg == WM_POWERBROADCAST && wparam.0 as u32 == PBT_POWERSETTINGCHANGE {
        let setting = unsafe { &*(lparam.0 as *const POWERBROADCAST_SETTING) };
        if setting.PowerSetting == GUID_CONSOLE_DISPLAY_STATE && setting.DataLength as usize >= size_of::<u32>() {
            // 0 = spento, 1 = acceso, 2 = attenuato.
            let value = unsafe { std::ptr::read_unaligned(setting.Data.as_ptr() as *const u32) };
            DISPLAY_OFF.store(value == 0, Ordering::Relaxed);
        }
        return LRESULT(1);
    }
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

/// Finestra nascosta che riceve le notifiche sullo stato dello schermo. Va tenuta viva e il thread
/// che la crea deve eseguire il message loop.
pub struct PowerWatcher {
    hwnd: HWND,
    notification: HPOWERNOTIFY,
}

impl PowerWatcher {
    pub fn new() -> Result<Self> {
        let hinstance = unsafe { GetModuleHandleW(None) }.context("GetModuleHandleW")?.into();
        let class = WNDCLASSW {
            lpfnWndProc: Some(power_proc),
            hInstance: hinstance,
            lpszClassName: w!("OrdusPowerWatcher"),
            ..Default::default()
        };
        // Se la classe esiste giÃ , CreateWindowExW la trova comunque.
        unsafe { RegisterClassW(&class) };
        let hwnd = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("OrdusPowerWatcher"),
                w!("Ordus power watcher"),
                WINDOW_STYLE(0),
                0,
                0,
                0,
                0,
                None,
                None,
                Some(hinstance),
                None,
            )
        }
        .context("creazione della finestra di controllo")?;
        let notification = unsafe {
            RegisterPowerSettingNotification(
                windows::Win32::Foundation::HANDLE(hwnd.0),
                &GUID_CONSOLE_DISPLAY_STATE,
                DEVICE_NOTIFY_WINDOW_HANDLE,
            )
        }
        .context("registrazione della notifica sullo stato dello schermo")?;
        Ok(Self { hwnd, notification })
    }
}

impl Drop for PowerWatcher {
    fn drop(&mut self) {
        unsafe {
            let _ = UnregisterPowerSettingNotification(self.notification);
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

