//! Tray host: receives apps' notification-area icons alongside Explorer.
//!
//! `Shell_NotifyIcon` finds the first top-level `Shell_TrayWnd` window and
//! sends it `WM_COPYDATA`. Azr keeps a hidden window of that class above
//! Explorer's, records every icon, and passes each message on to Explorer's
//! taskbar unchanged, so the taskbar keeps working as before. Clicks in Azr's
//! tray drawer reach the app the same way Explorer's would.

use std::sync::atomic::{AtomicIsize, AtomicU32, Ordering};
use std::sync::Mutex;
use windows::core::{w, GUID};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;

const SIGNATURE: u32 = 0x3475_3423;
const NIM_ADD: u32 = 0;
const NIM_MODIFY: u32 = 1;
const NIM_DELETE: u32 = 2;
const NIM_SETVERSION: u32 = 4;
const NIF_MESSAGE: u32 = 0x01;
const NIF_ICON: u32 = 0x02;
const NIF_TIP: u32 = 0x04;
const NIF_STATE: u32 = 0x08;
const NIF_GUID: u32 = 0x20;
const NIS_HIDDEN: u32 = 0x01;
const NIN_SELECT: u32 = WM_USER;
const T_RAISE: usize = 1;

// Offsets into the shell's tray message: a signature and NIM_* code, then a
// NOTIFYICONDATA with 32-bit handles, the same in 32- and 64-bit processes.
const O_MSG: usize = 4;
const O_HWND: usize = 12;
const O_UID: usize = 16;
const O_FLAGS: usize = 20;
const O_CALLBACK: usize = 24;
const O_ICON: usize = 28;
const O_TIP: usize = 32;
const O_STATE: usize = 288;
const O_STATE_MASK: usize = 292;
const O_VERSION: usize = 808;
const O_GUID: usize = 944;
const MIN_LEN: usize = 960;

/// One notification-area icon.
#[derive(Clone, Debug, PartialEq)]
pub struct TrayIcon {
    pub hwnd: isize,
    pub uid: u32,
    pub guid: Option<u128>,
    pub callback: u32,
    pub version: u32,
    pub tip: String,
    /// Azr's own copy of the icon, or 0.
    pub icon: isize,
    pub hidden: bool,
    pub pid: u32,
}

impl TrayIcon {
    fn same(&self, hwnd: isize, uid: u32, guid: Option<u128>) -> bool {
        match (self.guid, guid) {
            (Some(a), Some(b)) => a == b,
            _ => self.hwnd == hwnd && self.uid == uid,
        }
    }
}

static ICONS: Mutex<Vec<TrayIcon>> = Mutex::new(Vec::new());
static HOST: AtomicIsize = AtomicIsize::new(0);
static NOTIFY: AtomicIsize = AtomicIsize::new(0);
static NOTIFY_MSG: AtomicU32 = AtomicU32::new(0);
/// Screen rect of the drawer button, for apps asking where their icon is.
static ANCHOR: Mutex<Option<(i32, i32, i32, i32)>> = Mutex::new(None);

fn icons() -> std::sync::MutexGuard<'static, Vec<TrayIcon>> {
    ICONS.lock().unwrap_or_else(|e| e.into_inner())
}

fn u32_at(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}

/// Whether `hwnd` is Azr's own tray window.
pub fn is_host(hwnd: HWND) -> bool {
    let h = HOST.load(Ordering::Relaxed);
    h != 0 && hwnd.0 as isize == h
}

/// Explorer's real taskbar window, never Azr's tray window.
pub fn explorer_tray() -> Option<HWND> {
    let host = HOST.load(Ordering::Relaxed);
    unsafe {
        if host != 0 {
            if let Ok(h) =
                FindWindowExW(None, Some(HWND(host as *mut _)), w!("Shell_TrayWnd"), None)
            {
                if h.0 as isize != host {
                    return Some(h);
                }
            }
        }
        FindWindowW(w!("Shell_TrayWnd"), None)
            .ok()
            .filter(|h| h.0 as isize != host)
    }
}

/// The icons apps have shown, in the order they were added.
pub fn list() -> Vec<TrayIcon> {
    icons().iter().filter(|i| !i.hidden).cloned().collect()
}

/// Post `msg` to `hwnd` whenever the icons change.
pub fn notify(hwnd: isize, msg: u32) {
    NOTIFY_MSG.store(msg, Ordering::Relaxed);
    NOTIFY.store(hwnd, Ordering::Relaxed);
}

/// Where the drawer button is on screen.
pub fn set_anchor(rect: Option<(i32, i32, i32, i32)>) {
    *ANCHOR.lock().unwrap_or_else(|e| e.into_inner()) = rect;
}

fn changed() {
    let h = NOTIFY.load(Ordering::Relaxed);
    if h != 0 {
        unsafe {
            let _ = PostMessageW(
                Some(HWND(h as *mut _)),
                NOTIFY_MSG.load(Ordering::Relaxed),
                WPARAM(0),
                LPARAM(0),
            );
        }
    }
}

/// Start hosting icons. Apps are asked to show their icons again, so icons
/// added before Azr started are collected too.
pub fn start() {
    if HOST.load(Ordering::Relaxed) != 0 {
        return;
    }
    HOST.store(-1, Ordering::Relaxed);
    std::thread::spawn(|| unsafe {
        let Ok(module) = GetModuleHandleW(None) else {
            HOST.store(0, Ordering::Relaxed);
            return;
        };
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(proc),
            hInstance: module.into(),
            lpszClassName: w!("Shell_TrayWnd"),
            ..Default::default()
        });
        let Ok(hwnd) = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            w!("Shell_TrayWnd"),
            None,
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(module.into()),
            None,
        ) else {
            crate::log::line("systray", "tray window failed");
            HOST.store(0, Ordering::Relaxed);
            return;
        };
        HOST.store(hwnd.0 as isize, Ordering::Relaxed);
        // Apps in other integrity levels may send icons too.
        let _ = ChangeWindowMessageFilterEx(hwnd, WM_COPYDATA, MSGFLT_ALLOW, None);
        raise(hwnd);
        SetTimer(Some(hwnd), T_RAISE, 2000, None);
        let created = RegisterWindowMessageW(w!("TaskbarCreated"));
        let _ = SendNotifyMessageW(HWND_BROADCAST, created, WPARAM(0), LPARAM(0));
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    });
}

/// Keep Azr's window first in line for `Shell_NotifyIcon`, with the
/// taskbar's size for apps that read it.
fn raise(hwnd: HWND) {
    unsafe {
        let mut r = RECT::default();
        let real = explorer_tray().filter(|h| GetWindowRect(*h, &mut r).is_ok());
        let (x, y, cx, cy) = match real {
            Some(_) => (r.left, r.top, r.right - r.left, r.bottom - r.top),
            None => (0, 0, 0, 0),
        };
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            x,
            y,
            cx,
            cy,
            SWP_NOACTIVATE | SWP_HIDEWINDOW,
        );
    }
}

/// Send a message on to Explorer's taskbar and return its answer.
fn forward(m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let Some(real) = explorer_tray() else {
        return LRESULT(0);
    };
    let mut out = 0usize;
    unsafe {
        SendMessageTimeoutW(
            real,
            m,
            wp,
            lp,
            SMTO_ABORTIFHUNG | SMTO_NORMAL,
            1500,
            Some(&mut out),
        );
    }
    LRESULT(out as isize)
}

fn record(b: &[u8]) {
    if b.len() < MIN_LEN || u32_at(b, 0) != SIGNATURE {
        return;
    }
    let op = u32_at(b, O_MSG);
    let hwnd = u32_at(b, O_HWND) as i32 as isize;
    let uid = u32_at(b, O_UID);
    let flags = u32_at(b, O_FLAGS);
    let guid = (flags & NIF_GUID != 0).then(|| {
        let mut g = [0u8; 16];
        g.copy_from_slice(&b[O_GUID..O_GUID + 16]);
        GUID::from_values(
            u32::from_le_bytes([g[0], g[1], g[2], g[3]]),
            u16::from_le_bytes([g[4], g[5]]),
            u16::from_le_bytes([g[6], g[7]]),
            [g[8], g[9], g[10], g[11], g[12], g[13], g[14], g[15]],
        )
        .to_u128()
    });
    let mut list = icons();
    let at = list.iter().position(|i| i.same(hwnd, uid, guid));
    match op {
        NIM_DELETE => {
            if let Some(i) = at {
                let gone = list.remove(i);
                destroy(gone.icon);
            }
        }
        NIM_ADD | NIM_MODIFY | NIM_SETVERSION => {
            let i = match at {
                Some(i) => i,
                None if op == NIM_ADD || op == NIM_MODIFY => {
                    let mut pid = 0u32;
                    unsafe {
                        GetWindowThreadProcessId(HWND(hwnd as *mut _), Some(&mut pid));
                    }
                    list.push(TrayIcon {
                        hwnd,
                        uid,
                        guid,
                        callback: 0,
                        version: 0,
                        tip: String::new(),
                        icon: 0,
                        hidden: false,
                        pid,
                    });
                    list.len() - 1
                }
                None => return,
            };
            let it = &mut list[i];
            if op == NIM_SETVERSION {
                it.version = u32_at(b, O_VERSION);
            } else {
                if flags & NIF_MESSAGE != 0 {
                    it.callback = u32_at(b, O_CALLBACK);
                }
                if flags & NIF_ICON != 0 {
                    let h = u32_at(b, O_ICON) as i32 as isize;
                    let copy = if h != 0 {
                        unsafe { CopyIcon(HICON(h as *mut _)) }
                            .map(|c| c.0 as isize)
                            .unwrap_or(0)
                    } else {
                        0
                    };
                    destroy(std::mem::replace(&mut it.icon, copy));
                }
                if flags & NIF_TIP != 0 {
                    let units: Vec<u16> = b[O_TIP..O_TIP + 256]
                        .chunks_exact(2)
                        .map(|c| u16::from_le_bytes([c[0], c[1]]))
                        .take_while(|c| *c != 0)
                        .collect();
                    it.tip = String::from_utf16_lossy(&units);
                }
                if flags & NIF_STATE != 0 {
                    let mask = u32_at(b, O_STATE_MASK);
                    if mask & NIS_HIDDEN != 0 {
                        it.hidden = u32_at(b, O_STATE) & NIS_HIDDEN != 0;
                    }
                }
            }
        }
        _ => return,
    }
    drop(list);
    changed();
}

fn destroy(icon: isize) {
    if icon != 0 {
        unsafe {
            let _ = DestroyIcon(HICON(icon as *mut _));
        }
    }
}

/// Drop icons whose window has gone (an app that quit without removing them).
pub fn prune() {
    let mut list = icons();
    let before = list.len();
    list.retain(|i| {
        let alive = unsafe { IsWindow(Some(HWND(i.hwnd as *mut _))).as_bool() };
        if !alive {
            destroy(i.icon);
        }
        alive
    });
    let gone = list.len() != before;
    drop(list);
    if gone {
        changed();
    }
}

/// Where an app's icon is: the drawer button, for `Shell_NotifyIconGetRect`.
fn locate(b: &[u8]) -> Option<LRESULT> {
    // NOTIFYICONIDENTIFIER as the shell sends it: magic, which corner, size, hwnd, uid, guid.
    if b.len() < 20 {
        return None;
    }
    let corner = u32_at(b, 4);
    let (l, t, r, bt) = (*ANCHOR.lock().unwrap_or_else(|e| e.into_inner()))?;
    let hwnd = u32_at(b, 12) as i32 as isize;
    let uid = u32_at(b, 16);
    if !icons().iter().any(|i| i.hwnd == hwnd && i.uid == uid) {
        return None;
    }
    let pack = |x: i32, y: i32| LRESULT(((x as u16 as u32) | ((y as u16 as u32) << 16)) as isize);
    Some(if corner == 1 { pack(l, t) } else { pack(r, bt) })
}

unsafe extern "system" fn proc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match m {
        WM_COPYDATA => {
            let cds = &*(lp.0 as *const COPYDATASTRUCT);
            let bytes = if cds.lpData.is_null() {
                &[][..]
            } else {
                std::slice::from_raw_parts(cds.lpData as *const u8, cds.cbData as usize)
            };
            match cds.dwData {
                1 => {
                    record(bytes);
                    let real = forward(m, wp, lp);
                    // The icon is shown by Azr even if Explorer refused it.
                    if real.0 == 0 {
                        LRESULT(1)
                    } else {
                        real
                    }
                }
                3 => locate(bytes).unwrap_or_else(|| forward(m, wp, lp)),
                _ => forward(m, wp, lp),
            }
        }
        WM_TIMER if wp.0 == T_RAISE => {
            raise(h);
            prune();
            static REPORTED: std::sync::atomic::AtomicBool =
                std::sync::atomic::AtomicBool::new(false);
            if !REPORTED.swap(true, Ordering::Relaxed) {
                crate::log::line("systray", &format!("hosting {} tray icons", icons().len()));
            }
            LRESULT(0)
        }
        // Commands other programs send the taskbar (show desktop, etc.).
        WM_COMMAND | WM_SYSCOMMAND => forward(m, wp, lp),
        m if (WM_USER..0x8000).contains(&m) => forward(m, wp, lp),
        _ => DefWindowProcW(h, m, wp, lp),
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Click {
    Left,
    Double,
    Right,
    Middle,
}

/// Click an icon the way Explorer does: the app gets its callback message
/// for each mouse event, plus the select / context-menu notification newer
/// apps listen for. `(x, y)` is where on screen the app should show its menu.
pub fn click(icon: &TrayIcon, kind: Click, x: i32, y: i32) {
    if icon.callback == 0 {
        return;
    }
    unsafe {
        let _ = AllowSetForegroundWindow(icon.pid);
    }
    let hwnd = HWND(icon.hwnd as *mut _);
    let v4 = icon.version >= 4;
    let send = |event: u32| {
        let (wp, lp) = if v4 {
            (
                (x as u16 as usize) | ((y as u16 as usize) << 16),
                (event as u16 as isize) | ((icon.uid as u16 as isize) << 16),
            )
        } else {
            (icon.uid as usize, event as isize)
        };
        unsafe {
            let _ = PostMessageW(Some(hwnd), icon.callback, WPARAM(wp), LPARAM(lp));
        }
    };
    let newer = icon.version >= 3;
    match kind {
        Click::Left => {
            send(WM_LBUTTONDOWN);
            send(WM_LBUTTONUP);
            if newer {
                send(NIN_SELECT);
            }
        }
        Click::Double => {
            send(WM_LBUTTONDBLCLK);
            send(WM_LBUTTONUP);
        }
        Click::Right => {
            send(WM_RBUTTONDOWN);
            send(WM_RBUTTONUP);
            if newer {
                send(WM_CONTEXTMENU);
            }
        }
        Click::Middle => {
            send(WM_MBUTTONDOWN);
            send(WM_MBUTTONUP);
        }
    }
}

/// Mouse is over an icon: apps use this to refresh their tooltip text.
pub fn hover(icon: &TrayIcon, x: i32, y: i32) {
    if icon.callback == 0 {
        return;
    }
    let (wp, lp) = if icon.version >= 4 {
        (
            (x as u16 as usize) | ((y as u16 as usize) << 16),
            (WM_MOUSEMOVE as u16 as isize) | ((icon.uid as u16 as isize) << 16),
        )
    } else {
        (icon.uid as usize, WM_MOUSEMOVE as isize)
    };
    unsafe {
        let _ = PostMessageW(
            Some(HWND(icon.hwnd as *mut _)),
            icon.callback,
            WPARAM(wp),
            LPARAM(lp),
        );
    }
}
