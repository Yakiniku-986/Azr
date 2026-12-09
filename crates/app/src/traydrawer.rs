//! Tray drawer: the bar's take on Windows' hidden-icons flyout. A themed
//! panel under the bar button with every app's tray icon. Clicks go to the
//! app exactly as from the taskbar: left click, double click, middle click,
//! and right click for the app's own menu. The hovered app's tooltip shows
//! along the bottom.

use crate::popup::Popup;
use crate::prefs;
use azr_core::theme::Theme;
use azr_platform::icons::{self, Bitmap};
use azr_platform::log;
use azr_platform::systray::{self, Click, TrayIcon};
use azr_platform::text::{measure_face, mono_face_for, render_face, Style};
use azr_ui::gfx::Gfx;
use azr_ui::glass::GlassParams;
use std::cell::RefCell;
use std::collections::HashMap;
use std::time::Instant;
use windows::core::w;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetDoubleClickTime, GetKeyState, VK_APPS, VK_DOWN, VK_ESCAPE, VK_F10, VK_LEFT, VK_RETURN,
    VK_RIGHT, VK_SHIFT, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::UI::Color;
use windows::UI::Composition::{
    CompositionDrawingSurface, CompositionStretch, Compositor, ContainerVisual, SpriteVisual,
};
use windows_numerics::{Vector2, Vector3};

const WM_TRAY_CHANGED: u32 = WM_APP + 180;
/// Watches an app's menu while the drawer is inactive.
const T_WATCH: usize = 1;
const COLS: usize = 6;
const CELL: f32 = 40.0;
const PAD: f32 = 10.0;
const TIP_H: f32 = 30.0;
const ICON: f32 = 20.0;

type Rect = (f32, f32, f32, f32);

struct Drawer {
    popup: Popup,
    comp: Compositor,
    gfx: Gfx,
    u: f32,
    pal: Theme,
    anchor: (i32, i32, i32, i32),
    icons: Vec<TrayIcon>,
    hover: Option<usize>,
    last_left: Option<(usize, Instant)>,
    /// App whose right-click menu is up: the drawer stays open for it.
    menu_pid: Option<u32>,
    ui: ContainerVisual,
    pics: HashMap<(isize, u32, isize), Option<CompositionDrawingSurface>>,
}

thread_local! {
    static D: RefCell<Option<Drawer>> = const { RefCell::new(None) };
}

fn with<R>(f: impl FnOnce(&mut Drawer) -> R) -> Option<R> {
    D.with(|c| c.try_borrow_mut().ok()?.as_mut().map(f))
}

fn col(rgb: [u8; 3], a: u8) -> Color {
    Color {
        A: a,
        R: rgb[0],
        G: rgb[1],
        B: rgb[2],
    }
}

fn recolor(b: &Bitmap, rgb: [u8; 3]) -> Vec<u8> {
    let mut out = b.bgra.clone();
    for px in out.chunks_exact_mut(4) {
        let a = px[3] as u32;
        px[0] = (rgb[2] as u32 * a / 255) as u8;
        px[1] = (rgb[1] as u32 * a / 255) as u8;
        px[2] = (rgb[0] as u32 * a / 255) as u8;
    }
    out
}

fn rounded(
    comp: &Compositor,
    r: Rect,
    radius: f32,
    c: Color,
) -> windows_core::Result<SpriteVisual> {
    let v = comp.CreateSpriteVisual()?;
    v.SetSize(Vector2 { X: r.2, Y: r.3 })?;
    v.SetOffset(Vector3 {
        X: r.0,
        Y: r.1,
        Z: 0.0,
    })?;
    v.SetBrush(&comp.CreateColorBrushWithColor(c)?)?;
    if radius > 0.0 {
        let g = comp.CreateRoundedRectangleGeometry()?;
        g.SetSize(Vector2 { X: r.2, Y: r.3 })?;
        g.SetCornerRadius(Vector2 {
            X: radius,
            Y: radius,
        })?;
        let clip = comp.CreateGeometricClip()?;
        clip.SetGeometry(&g)?;
        v.SetClip(&clip)?;
    }
    Ok(v)
}

fn cursor() -> (i32, i32) {
    let mut p = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut p);
    }
    (p.x, p.y)
}

pub fn is_open() -> bool {
    D.with(|c| c.try_borrow().map(|b| b.is_some()).unwrap_or(true))
}

/// Open the drawer under the bar button at `anchor` (screen rect: left, top,
/// right, bottom), or close it when it is open.
pub fn toggle(comp: &Compositor, anchor: (i32, i32, i32, i32)) {
    systray::start();
    systray::set_anchor(Some(anchor));
    if is_open() {
        close();
        return;
    }
    match Drawer::open(comp, anchor) {
        Ok(d) => {
            let hwnd = d.popup.hwnd;
            let root = d.popup.root().clone();
            systray::notify(hwnd.0 as isize, WM_TRAY_CHANGED);
            D.with(|c| *c.borrow_mut() = Some(d));
            with(Drawer::layout);
            unsafe {
                let _ = root.SetOpacity(0.0);
                let _ = ShowWindow(hwnd, SW_SHOW);
                let _ = SetForegroundWindow(hwnd);
            }
            let _ = crate::motion::scalar(comp, &root, "Opacity", 0.0, 1.0, 90);
            let _ = root.SetOpacity(1.0);
        }
        Err(e) => log::line("traydrawer", &format!("open failed: {e}")),
    }
}

pub fn close() {
    let Some(d) = D.with(|c| c.try_borrow_mut().ok().and_then(|mut b| b.take())) else {
        return;
    };
    systray::notify(0, 0);
    let h = d.popup.hwnd;
    drop(d);
    unsafe {
        let _ = DestroyWindow(h);
    }
}

impl Drawer {
    fn open(comp: &Compositor, anchor: (i32, i32, i32, i32)) -> windows_core::Result<Drawer> {
        let popup = Popup::new_with(
            comp,
            w!("AzrTrayDrawer"),
            Some(proc),
            WINDOW_EX_STYLE(0),
            GlassParams::dark((10.0, 10.0), 0.0),
            true,
        )?;
        popup.panel.set_rect(0.0, 0.0, 0.0, 0.0)?;
        let u = unsafe { GetDpiForWindow(popup.hwnd) }.max(96) as f32 / 96.0;
        let ui = comp.CreateContainerVisual()?;
        popup.content.Children()?.InsertAtTop(&ui)?;
        Ok(Drawer {
            popup,
            comp: comp.clone(),
            gfx: Gfx::shared(comp)?,
            u,
            pal: azr_core::theme::bar_palette(&prefs::get()),
            anchor,
            icons: systray::list(),
            hover: None,
            last_left: None,
            menu_pid: None,
            ui,
            pics: HashMap::new(),
        })
    }

    fn cols(&self) -> usize {
        self.icons.len().clamp(1, COLS)
    }

    fn size(&self) -> (f32, f32) {
        let u = self.u;
        if self.icons.is_empty() {
            return (240.0 * u, 2.0 * PAD * u + TIP_H * u);
        }
        let rows = self.icons.len().div_ceil(COLS);
        let w = (2.0 * PAD + self.cols() as f32 * CELL).max(200.0) * u;
        (w, (2.0 * PAD + rows as f32 * CELL + TIP_H) * u)
    }

    fn cell(&self, i: usize) -> Rect {
        let u = self.u;
        let (w, _) = self.size();
        let grid_w = self.cols() as f32 * CELL * u;
        let x0 = (w - grid_w) / 2.0;
        let (r, c) = (i / COLS, i % COLS);
        (
            x0 + c as f32 * CELL * u,
            PAD * u + r as f32 * CELL * u,
            CELL * u,
            CELL * u,
        )
    }

    /// Size and place the window under the button, then draw.
    fn layout(&mut self) {
        let (w, h) = self.size();
        let (l, _, r, b) = self.anchor;
        let gap = (6.0 * self.u).round() as i32;
        let work = crate::popup::pointer_work_area();
        let (pw, ph) = (w.round() as i32, h.round() as i32);
        // Right-aligned with the button, kept on screen.
        let x = (r - pw).max(work.left + gap).min(work.right - pw - gap);
        let x = if x + pw < l { l } else { x };
        let _ = self.popup.set_rect(x, b + gap, pw, ph);
        self.render();
    }

    fn icon_pic(&mut self, i: usize) -> Option<CompositionDrawingSurface> {
        let it = &self.icons[i];
        let key = (it.hwnd, it.uid, it.icon);
        if let Some(p) = self.pics.get(&key) {
            return p.clone();
        }
        let px = (ICON * self.u * 2.0).round() as u32;
        let s = icons::from_hicon(it.icon, px)
            .and_then(|b| self.gfx.surface_from_bgra(b.w, b.h, &b.bgra).ok());
        self.pics.insert(key, s.clone());
        s
    }

    fn add(&self, v: &SpriteVisual) {
        if let Ok(k) = self.ui.Children() {
            let _ = k.InsertAtTop(v);
        }
    }

    fn place(&self, s: &CompositionDrawingSurface, r: Rect) {
        let go = || -> windows_core::Result<SpriteVisual> {
            let b = self.comp.CreateSurfaceBrushWithSurface(s)?;
            b.SetStretch(CompositionStretch::Uniform)?;
            let v = self.comp.CreateSpriteVisual()?;
            v.SetBrush(&b)?;
            v.SetSize(Vector2 { X: r.2, Y: r.3 })?;
            v.SetOffset(Vector3 {
                X: r.0.round(),
                Y: r.1.round(),
                Z: 0.0,
            })?;
            Ok(v)
        };
        if let Ok(v) = go() {
            self.add(&v);
        }
    }

    fn text(&self, s: &str, px: f32, rgb: [u8; 3], x: f32, cy: f32, max: f32) {
        let st = Style {
            px: px.round() as i32,
            weight: 500,
        };
        let mut s: String = s.to_string();
        let face = mono_face_for(&s);
        while measure_face(&s, &st, face).0 as f32 > max && s.chars().count() > 1 {
            s.pop();
            while s.ends_with(' ') {
                s.pop();
            }
            if !s.ends_with('\u{2026}') {
                s.pop();
                s.push('\u{2026}');
            }
        }
        let (tw, th) = measure_face(&s, &st, face);
        let Some(b) = render_face(&s, &st, face, tw + 2, th) else {
            return;
        };
        if let Ok(surf) = self.gfx.surface_from_bgra(b.w, b.h, &recolor(&b, rgb)) {
            let (w, h) = (b.w as f32, b.h as f32);
            self.place(&surf, (x, cy - h / 2.0, w, h));
        }
    }

    fn render(&mut self) {
        if let Ok(k) = self.ui.Children() {
            let _ = k.RemoveAll();
        }
        let u = self.u;
        let pal = self.pal;
        let (w, h) = self.size();
        let line = u.max(1.0);
        let radius = 8.0 * u;
        if let Ok(v) = rounded(&self.comp, (0.0, 0.0, w, h), radius, col(pal.edge, 200)) {
            self.add(&v);
        }
        if let Ok(v) = rounded(
            &self.comp,
            (line, line, w - 2.0 * line, h - 2.0 * line),
            radius - line,
            col(pal.fill, 246),
        ) {
            self.add(&v);
        }
        let dim = [
            ((pal.text[0] as u16 + pal.fill[0] as u16) / 2) as u8,
            ((pal.text[1] as u16 + pal.fill[1] as u16) / 2) as u8,
            ((pal.text[2] as u16 + pal.fill[2] as u16) / 2) as u8,
        ];
        let tip_cy = h - PAD * u - TIP_H * u / 2.0 + 4.0 * u;
        if self.icons.is_empty() {
            self.text(
                "No background apps",
                12.5 * u,
                dim,
                14.0 * u,
                h / 2.0,
                w - 28.0 * u,
            );
            return;
        }
        for i in 0..self.icons.len() {
            let r = self.cell(i);
            let inner = (r.0 + 3.0 * u, r.1 + 3.0 * u, r.2 - 6.0 * u, r.3 - 6.0 * u);
            if self.hover == Some(i) {
                if let Ok(v) = rounded(&self.comp, inner, 6.0 * u, col(pal.edge, 70)) {
                    self.add(&v);
                }
            }
            let sz = ICON * u;
            let ir = (r.0 + (r.2 - sz) / 2.0, r.1 + (r.3 - sz) / 2.0, sz, sz);
            match self.icon_pic(i) {
                Some(s) => self.place(&s, ir),
                None => {
                    if let Ok(v) = rounded(&self.comp, ir, 4.0 * u, col(pal.edge, 90)) {
                        self.add(&v);
                    }
                }
            }
        }
        // Separator, then the hovered app's tooltip (or a count).
        if let Ok(v) = rounded(
            &self.comp,
            (
                PAD * u,
                h - PAD * u - TIP_H * u + 2.0 * u,
                w - 2.0 * PAD * u,
                line,
            ),
            0.0,
            col(pal.edge, 90),
        ) {
            self.add(&v);
        }
        let (tip, rgb) = match self.hover.and_then(|i| self.icons.get(i)) {
            Some(it) if !it.tip.trim().is_empty() => (
                it.tip
                    .lines()
                    .map(str::trim)
                    .filter(|l| !l.is_empty())
                    .collect::<Vec<_>>()
                    .join(" \u{00B7} "),
                pal.text,
            ),
            _ => {
                let n = self.icons.len();
                (
                    format!("{n} app{} in the background", if n == 1 { "" } else { "s" }),
                    dim,
                )
            }
        };
        self.text(
            &tip,
            12.0 * u,
            rgb,
            PAD * u + 4.0 * u,
            tip_cy,
            w - 2.0 * PAD * u - 8.0 * u,
        );
    }

    fn at(&self, x: f32, y: f32) -> Option<usize> {
        (0..self.icons.len()).find(|&i| {
            let r = self.cell(i);
            x >= r.0 && y >= r.1 && x < r.0 + r.2 && y < r.1 + r.3
        })
    }

    fn set_hover(&mut self, h: Option<usize>) {
        if h != self.hover {
            self.hover = h;
            if let Some(it) = h.and_then(|i| self.icons.get(i)) {
                let (x, y) = cursor();
                systray::hover(it, x, y);
            }
            self.render();
        }
    }

    /// Screen centre of icon `i`, where the app should anchor its menu.
    fn screen_point(&self, i: usize) -> (i32, i32) {
        let r = self.cell(i);
        let (x, y, _, _) = self.popup.rect;
        (x + (r.0 + r.2 / 2.0) as i32, y + (r.1 + r.3 / 2.0) as i32)
    }

    fn reload(&mut self) {
        self.icons = systray::list();
        if self.hover.is_some_and(|h| h >= self.icons.len()) {
            self.hover = None;
        }
        self.layout();
    }

    /// Which icon a click lands on, and how: two left clicks in a row on
    /// the same icon make a double click.
    fn click_kind(&mut self, i: usize, left: bool) -> Click {
        if !left {
            return Click::Right;
        }
        let dbl = unsafe { GetDoubleClickTime() } as u128;
        let double = self
            .last_left
            .is_some_and(|(j, t)| j == i && t.elapsed().as_millis() <= dbl);
        self.last_left = if double {
            None
        } else {
            Some((i, Instant::now()))
        };
        if double {
            Click::Double
        } else {
            Click::Left
        }
    }

    fn key(&mut self, vk: u16) -> Option<(TrayIcon, Click, (i32, i32))> {
        let n = self.icons.len();
        if n == 0 {
            return None;
        }
        let cur = self.hover.unwrap_or(0) as i32;
        let cols = COLS as i32;
        let mv = |d: i32| Some((cur + d).clamp(0, n as i32 - 1) as usize);
        match vk {
            v if v == VK_LEFT.0 => self.set_hover(mv(-1)),
            v if v == VK_RIGHT.0 => self.set_hover(mv(1)),
            v if v == VK_UP.0 => self.set_hover(mv(-cols)),
            v if v == VK_DOWN.0 => self.set_hover(mv(cols)),
            v if v == VK_RETURN.0 => {
                let i = cur as usize;
                return Some((self.icons[i].clone(), Click::Left, self.screen_point(i)));
            }
            v if v == VK_APPS.0 || (v == VK_F10.0 && shift()) => {
                let i = cur as usize;
                return Some((self.icons[i].clone(), Click::Right, self.screen_point(i)));
            }
            _ => {}
        }
        None
    }
}

fn set_topmost(h: HWND, on: bool) {
    unsafe {
        let _ = SetWindowPos(
            h,
            Some(if on { HWND_TOPMOST } else { HWND_NOTOPMOST }),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
    }
}

/// Click an icon; a right click keeps the drawer open for the app's menu.
fn send(icon: &TrayIcon, kind: Click, x: i32, y: i32) {
    if kind == Click::Right {
        with(|d| {
            d.menu_pid = Some(icon.pid);
            // Step out of always-on-top so the app's menu opens above the drawer.
            set_topmost(d.popup.hwnd, false);
        });
    }
    systray::click(icon, kind, x, y);
}

impl Drawer {
    /// While an app's right-click menu is up the drawer stays open. True
    /// once it should close: the app opened a real window, you switched to
    /// another app, or you clicked outside after the menu went away.
    fn menu_over(&self) -> bool {
        use windows::Win32::UI::Input::KeyboardAndMouse::{
            GetAsyncKeyState, VK_LBUTTON, VK_RBUTTON,
        };
        let Some(app) = self.menu_pid else {
            return false;
        };
        unsafe {
            let fg = GetForegroundWindow();
            if fg == self.popup.hwnd {
                return false;
            }
            let menu_up =
                FindWindowW(w!("#32768"), None).is_ok_and(|m| IsWindowVisible(m).as_bool());
            if menu_up {
                return false;
            }
            let mut pid = 0u32;
            GetWindowThreadProcessId(fg, Some(&mut pid));
            if pid != app && pid != std::process::id() && !fg.is_invalid() {
                return true;
            }
            let style = GetWindowLongW(fg, GWL_STYLE) as u32;
            if pid == app && IsWindowVisible(fg).as_bool() && style & WS_CAPTION.0 == WS_CAPTION.0 {
                return true;
            }
            // The menu closed without opening anything: a click outside closes.
            let down = GetAsyncKeyState(VK_LBUTTON.0 as i32) < 0
                || GetAsyncKeyState(VK_RBUTTON.0 as i32) < 0;
            let (cx, cy) = cursor();
            let (x, y, w, h) = self.popup.rect;
            down && !(cx >= x && cy >= y && cx < x + w && cy < y + h)
        }
    }
}

fn shift() -> bool {
    unsafe { (GetKeyState(VK_SHIFT.0 as i32) as u16 & 0x8000) != 0 }
}

fn xy(lp: LPARAM) -> (f32, f32) {
    (
        (lp.0 & 0xFFFF) as i16 as f32,
        ((lp.0 >> 16) & 0xFFFF) as i16 as f32,
    )
}

unsafe extern "system" fn proc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match m {
        WM_TRAY_CHANGED => {
            with(Drawer::reload);
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let (x, y) = xy(lp);
            with(|d| {
                let i = d.at(x, y);
                d.set_hover(i);
            });
            let mut t = windows::Win32::UI::Input::KeyboardAndMouse::TRACKMOUSEEVENT {
                cbSize: size_of::<windows::Win32::UI::Input::KeyboardAndMouse::TRACKMOUSEEVENT>()
                    as u32,
                dwFlags: windows::Win32::UI::Input::KeyboardAndMouse::TME_LEAVE,
                hwndTrack: h,
                dwHoverTime: 0,
            };
            let _ = windows::Win32::UI::Input::KeyboardAndMouse::TrackMouseEvent(&mut t);
            LRESULT(0)
        }
        0x02A3 => {
            // WM_MOUSELEAVE
            with(|d| d.set_hover(None));
            LRESULT(0)
        }
        WM_LBUTTONUP | WM_RBUTTONUP | WM_MBUTTONUP => {
            let (x, y) = xy(lp);
            let hit = with(|d| {
                let i = d.at(x, y)?;
                let kind = match m {
                    WM_MBUTTONUP => Click::Middle,
                    _ => d.click_kind(i, m == WM_LBUTTONUP),
                };
                Some((d.icons[i].clone(), kind))
            })
            .flatten();
            if let Some((icon, kind)) = hit {
                let (cx, cy) = cursor();
                send(&icon, kind, cx, cy);
            }
            LRESULT(0)
        }
        WM_KEYDOWN | WM_SYSKEYDOWN => {
            if wp.0 as u16 == VK_ESCAPE.0 {
                close();
                return LRESULT(0);
            }
            if let Some((icon, kind, (x, y))) = with(|d| d.key(wp.0 as u16)).flatten() {
                send(&icon, kind, x, y);
            }
            LRESULT(0)
        }
        WM_ACTIVATE => {
            if (wp.0 & 0xFFFF) as u32 == WA_INACTIVE {
                // An app's right-click menu takes the focus: stay open and
                // watch it. Anything else closes the drawer.
                if with(|d| d.menu_pid.is_some()) == Some(true) {
                    SetTimer(Some(h), T_WATCH, 100, None);
                } else {
                    close();
                }
            } else {
                let _ = KillTimer(Some(h), T_WATCH);
                with(|d| d.menu_pid = None);
                set_topmost(h, true);
            }
            LRESULT(0)
        }
        WM_TIMER if wp.0 == T_WATCH => {
            if with(|d| d.menu_over()) == Some(true) {
                close();
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(h, m, wp, lp),
    }
}
