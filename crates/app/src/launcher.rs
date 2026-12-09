//! Themed launcher: quick search restyled for the wallpaper theme. A wide
//! panel with the wallpaper on the left (search field above, Windows / Run /
//! Applications tabs below) and the results list on the right.

use crate::popup::Popup;
use crate::prefs;
use azr_core::search;
use azr_core::theme::Theme;
use azr_platform::apps::{self, App};
use azr_platform::icons::{self, Bitmap};
use azr_platform::text::{measure_face, mono_face_for, render_face, render_icon, Style};
use azr_platform::{launch, log, wallpaper, wic, wins};
use azr_ui::gfx::Gfx;
use azr_ui::glass::GlassParams;
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::mpsc::{channel, Receiver};
use windows::core::w;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, VK_BACK, VK_CONTROL, VK_DOWN, VK_END, VK_ESCAPE, VK_HOME, VK_NEXT, VK_PRIOR,
    VK_RETURN, VK_SHIFT, VK_TAB, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::UI::Color;
use windows::UI::Composition::{
    CompositionDrawingSurface, CompositionStretch, Compositor, ContainerVisual, SpriteVisual,
};
use windows_numerics::{Vector2, Vector3};

const WM_ICONS: u32 = WM_APP + 160;
const WM_WALL: u32 = WM_APP + 161;
const ICON_PX: i32 = 32;
/// Panel size at 100% scale.
const W: f32 = 980.0;
const H: f32 = 480.0;
const ROW_H: f32 = 56.0;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Tab {
    Windows,
    Run,
    Apps,
}

const TABS: [(Tab, &str); 3] = [
    (Tab::Windows, "Windows"),
    (Tab::Run, "Run"),
    (Tab::Apps, "Applications"),
];

#[derive(Clone)]
enum Target {
    App(String),
    Window(isize),
    Command(String),
}

struct Row {
    title: String,
    icon: Option<String>,
    target: Target,
}

#[derive(Clone, Copy)]
enum Hit {
    Row(usize),
    Tab(Tab),
}

type Rect = (f32, f32, f32, f32);

struct Launcher {
    popup: Popup,
    comp: Compositor,
    gfx: Gfx,
    u: f32,
    pal: Theme,
    tab: Tab,
    query: String,
    rows: Vec<Row>,
    sel: usize,
    scroll: usize,
    apps: Vec<App>,
    names: Vec<String>,
    wall: SpriteVisual,
    wall_rx: Option<Receiver<(String, Bitmap)>>,
    ui: ContainerVisual,
    icons: icons::Worker,
    icon_cache: HashMap<String, Option<CompositionDrawingSurface>>,
    text_cache: HashMap<String, (CompositionDrawingSurface, f32, f32)>,
    hits: Vec<(Rect, Hit)>,
}

thread_local! {
    static L: RefCell<Option<Launcher>> = const { RefCell::new(None) };
    /// The decoded wallpaper, kept between openings.
    static WALL: RefCell<Option<(String, CompositionDrawingSurface)>> = const { RefCell::new(None) };
}

fn with<R>(f: impl FnOnce(&mut Launcher) -> R) -> Option<R> {
    L.with(|c| c.try_borrow_mut().ok()?.as_mut().map(f))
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

fn key_down(vk: u16) -> bool {
    unsafe { (GetKeyState(vk as i32) as u16 & 0x8000) != 0 }
}

fn inside(r: Rect, x: f32, y: f32) -> bool {
    x >= r.0 && y >= r.1 && x < r.0 + r.2 && y < r.1 + r.3
}

/// Whether the themed launcher replaces quick search right now.
pub fn wanted() -> bool {
    azr_core::theme::active(&prefs::get()).is_some()
}

pub fn is_open() -> bool {
    L.with(|c| c.try_borrow().map(|b| b.is_some()).unwrap_or(true))
}

/// Open the launcher, or close it when it is already open.
pub fn toggle(comp: &Compositor) {
    if is_open() {
        close();
        return;
    }
    match Launcher::open(comp) {
        Ok(l) => {
            let hwnd = l.popup.hwnd;
            let root = l.popup.root().clone();
            L.with(|c| *c.borrow_mut() = Some(l));
            with(|l| {
                l.rebuild();
                l.render();
            });
            unsafe {
                let _ = root.SetOpacity(0.0);
                let _ = ShowWindow(hwnd, SW_SHOW);
                let _ = SetForegroundWindow(hwnd);
            }
            let _ = crate::motion::scalar(comp, &root, "Opacity", 0.0, 1.0, 90);
            let _ = root.SetOpacity(1.0);
        }
        Err(e) => log::line("launcher", &format!("open failed: {e}")),
    }
}

pub fn close() {
    let Some(l) = L.with(|c| c.try_borrow_mut().ok().and_then(|mut b| b.take())) else {
        return;
    };
    let h = l.popup.hwnd;
    drop(l);
    unsafe {
        let _ = DestroyWindow(h);
    }
}

fn run_command(q: &str) {
    let q = q.trim();
    if q.is_empty() {
        return;
    }
    match q.split_once(' ') {
        Some((prog, args)) if !args.trim().is_empty() => launch::run(prog, args.trim()),
        _ => launch::open(q),
    }
}

fn perform(t: Target) {
    match t {
        Target::App(path) => crate::spotlight::open_app(&path),
        Target::Window(h) => {
            wins::focus::activate(h, 0);
        }
        Target::Command(q) => run_command(&q),
    }
}

impl Launcher {
    fn open(comp: &Compositor) -> windows_core::Result<Launcher> {
        let mut popup = Popup::new_with(
            comp,
            w!("AzrLauncher"),
            Some(proc),
            WINDOW_EX_STYLE(0),
            GlassParams::dark((10.0, 10.0), 0.0),
            true,
        )?;
        let work = crate::popup::pointer_work_area();
        let (ww, wh) = (
            (work.right - work.left) as f32,
            (work.bottom - work.top) as f32,
        );
        let dpi = unsafe { GetDpiForWindow(popup.hwnd) }.max(96) as f32 / 96.0;
        let u = dpi.min(ww * 0.92 / W).min(wh * 0.85 / H);
        let (pw, ph) = ((W * u).round() as i32, (H * u).round() as i32);
        popup.set_rect(
            work.left + (ww as i32 - pw) / 2,
            work.top + (wh as i32 - ph) * 2 / 5,
            pw,
            ph,
        )?;
        popup.panel.set_rect(0.0, 0.0, 0.0, 0.0)?;
        let gfx = Gfx::shared(comp)?;
        let pal = azr_core::theme::bar_palette(&prefs::get());
        let (pw, ph) = (pw as f32, ph as f32);
        let root = popup.content.clone();

        // Border, then everything else clipped to the rounded panel inside it.
        let line = u.max(1.0);
        let radius = 12.0 * u;
        let border = rounded(comp, (0.0, 0.0, pw, ph), radius, col(pal.edge, 130))?;
        root.Children()?.InsertAtTop(&border)?;
        let frame = comp.CreateContainerVisual()?;
        frame.SetOffset(Vector3 {
            X: line,
            Y: line,
            Z: 0.0,
        })?;
        let (fw, fh) = (pw - 2.0 * line, ph - 2.0 * line);
        frame.SetSize(Vector2 { X: fw, Y: fh })?;
        let g = comp.CreateRoundedRectangleGeometry()?;
        g.SetSize(Vector2 { X: fw, Y: fh })?;
        g.SetCornerRadius(Vector2 {
            X: radius - line,
            Y: radius - line,
        })?;
        let clip = comp.CreateGeometricClip()?;
        clip.SetGeometry(&g)?;
        frame.SetClip(&clip)?;
        root.Children()?.InsertAtTop(&frame)?;

        let base = rounded(comp, (0.0, 0.0, fw, fh), 0.0, col(pal.fill, 250))?;
        frame.Children()?.InsertAtTop(&base)?;
        let wall = comp.CreateSpriteVisual()?;
        wall.SetSize(Vector2 { X: fw / 2.0, Y: fh })?;
        wall.SetBrush(&comp.CreateColorBrushWithColor(col(pal.edge, 40))?)?;
        frame.Children()?.InsertAtTop(&wall)?;
        let ui = comp.CreateContainerVisual()?;
        frame.Children()?.InsertAtTop(&ui)?;

        let hwnd = popup.hwnd.0 as isize;
        let icons = icons::spawn_worker(ICON_PX, move || unsafe {
            let _ = PostMessageW(Some(HWND(hwnd as *mut _)), WM_ICONS, WPARAM(0), LPARAM(0));
        });
        let apps = apps::snapshot();
        let names = apps.iter().map(|a| a.name.clone()).collect();
        let mut l = Launcher {
            popup,
            comp: comp.clone(),
            gfx,
            u,
            pal,
            tab: Tab::Apps,
            query: String::new(),
            rows: Vec::new(),
            sel: 0,
            scroll: 0,
            apps,
            names,
            wall,
            wall_rx: None,
            ui,
            icons,
            icon_cache: HashMap::new(),
            text_cache: HashMap::new(),
            hits: Vec::new(),
        };
        l.load_wallpaper();
        Ok(l)
    }

    fn load_wallpaper(&mut self) {
        let Some(path) = wallpaper::current() else {
            return;
        };
        let key = path.to_string_lossy().to_string();
        let cached = WALL.with(|c| {
            c.borrow()
                .as_ref()
                .filter(|(p, _)| *p == key)
                .map(|(_, s)| s.clone())
        });
        if let Some(s) = cached {
            self.show_wall(&s);
            return;
        }
        let (tx, rx) = channel();
        self.wall_rx = Some(rx);
        let hwnd = self.popup.hwnd.0 as isize;
        std::thread::spawn(move || unsafe {
            use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            if let Some(b) = wic::decode_file_fit(&key, 1280) {
                if tx.send((key, b)).is_ok() {
                    let _ = PostMessageW(Some(HWND(hwnd as *mut _)), WM_WALL, WPARAM(0), LPARAM(0));
                }
            }
        });
    }

    fn receive_wallpaper(&mut self) {
        let Some(Ok((key, b))) = self.wall_rx.as_ref().map(|r| r.try_recv()) else {
            return;
        };
        if let Ok(s) = self.gfx.surface_from_bgra(b.w, b.h, &b.bgra) {
            self.show_wall(&s);
            WALL.with(|c| *c.borrow_mut() = Some((key, s)));
        }
    }

    fn show_wall(&self, s: &CompositionDrawingSurface) {
        if let Ok(b) = self.comp.CreateSurfaceBrushWithSurface(s) {
            let _ = b.SetStretch(CompositionStretch::UniformToFill);
            let _ = self.wall.SetBrush(&b);
        }
    }

    // ---- results ----

    fn rebuild(&mut self) {
        let q = self.query.trim().to_string();
        self.rows = match self.tab {
            Tab::Apps => self.app_rows(&q),
            Tab::Windows => {
                let ql = q.to_lowercase();
                wins::enumerate::list(std::process::id())
                    .into_iter()
                    .filter(|w| {
                        ql.is_empty()
                            || w.title.to_lowercase().contains(&ql)
                            || w.name.to_lowercase().contains(&ql)
                    })
                    .map(|w| Row {
                        title: if w.title.is_empty() {
                            w.name.clone()
                        } else {
                            w.title.clone()
                        },
                        icon: (!w.path.is_empty()).then(|| w.path.clone()),
                        target: Target::Window(w.hwnd),
                    })
                    .collect()
            }
            Tab::Run => {
                if q.is_empty() {
                    Vec::new()
                } else {
                    let mut v = vec![Row {
                        title: format!("Run  {q}"),
                        icon: None,
                        target: Target::Command(q.clone()),
                    }];
                    v.extend(self.app_rows(&q).into_iter().take(6));
                    v
                }
            }
        };
        self.sel = 0;
        self.scroll = 0;
    }

    fn app_rows(&self, q: &str) -> Vec<Row> {
        let row = |a: &App| Row {
            title: a.name.clone(),
            icon: Some(a.path.clone()),
            target: Target::App(a.path.clone()),
        };
        if q.is_empty() {
            let mut v: Vec<&App> = self.apps.iter().filter(|a| a.listed).collect();
            v.sort_by_key(|a| a.name.to_lowercase());
            return v.into_iter().map(row).collect();
        }
        let alias = q.to_lowercase();
        search::rank_apps_with_aliases(
            q,
            &self.names,
            60,
            |i| {
                let a = &self.apps[i];
                if !a.listed {
                    0
                } else if a.is_system() {
                    1
                } else {
                    2
                }
            },
            |_| 0,
            |i| {
                let a = &self.apps[i];
                a.listed && search::app_alias(&alias, &a.name, &a.path)
            },
        )
        .into_iter()
        .map(|i| row(&self.apps[i]))
        .collect()
    }

    fn visible_rows(&self) -> usize {
        (((H - 32.0) / ROW_H).floor() as usize).max(1)
    }

    fn move_sel(&mut self, d: i32) {
        if self.rows.is_empty() {
            return;
        }
        let n = self.rows.len() as i32;
        self.sel = (self.sel as i32 + d).clamp(0, n - 1) as usize;
        let vis = self.visible_rows();
        if self.sel < self.scroll {
            self.scroll = self.sel;
        } else if self.sel >= self.scroll + vis {
            self.scroll = self.sel + 1 - vis;
        }
        self.render();
    }

    fn scroll_by(&mut self, d: i32) {
        let max = self.rows.len().saturating_sub(self.visible_rows()) as i32;
        let s = (self.scroll as i32 + d).clamp(0, max) as usize;
        if s != self.scroll {
            self.scroll = s;
            let vis = self.visible_rows();
            self.sel = self
                .sel
                .clamp(s, s + vis - 1)
                .min(self.rows.len().saturating_sub(1));
            self.render();
        }
    }

    fn set_tab(&mut self, t: Tab) {
        if t != self.tab {
            self.tab = t;
            self.rebuild();
            self.render();
        }
    }

    fn next_tab(&mut self, back: bool) {
        let i = TABS.iter().position(|(t, _)| *t == self.tab).unwrap_or(2) as i32;
        let n = TABS.len() as i32;
        let j = (i + if back { n - 1 } else { 1 }) % n;
        self.set_tab(TABS[j as usize].0);
    }

    fn chosen(&self) -> Option<Target> {
        self.rows.get(self.sel).map(|r| r.target.clone())
    }

    // ---- drawing ----

    fn rr(&self, r: Rect, radius: f32, c: Color) {
        if let Ok(v) = rounded(&self.comp, r, radius, c) {
            if let Ok(k) = self.ui.Children() {
                let _ = k.InsertAtTop(&v);
            }
        }
    }

    fn place(&self, surf: &CompositionDrawingSurface, x: f32, y: f32, w: f32, h: f32) {
        let go = || -> windows_core::Result<()> {
            let b = self.comp.CreateSurfaceBrushWithSurface(surf)?;
            b.SetStretch(CompositionStretch::Uniform)?;
            let v = self.comp.CreateSpriteVisual()?;
            v.SetBrush(&b)?;
            v.SetSize(Vector2 { X: w, Y: h })?;
            v.SetOffset(Vector3 {
                X: x.round(),
                Y: y.round(),
                Z: 0.0,
            })?;
            self.ui.Children()?.InsertAtTop(&v)
        };
        let _ = go();
    }

    /// Draw `s` with its left edge at `x`, vertically centred on `cy`.
    #[allow(clippy::too_many_arguments)]
    fn text(&mut self, s: &str, px: f32, weight: i32, rgb: [u8; 3], x: f32, cy: f32, max: f32) {
        let s = fit(s, px, weight, max);
        let key = format!("{px}|{weight}|{rgb:?}|{s}");
        if !self.text_cache.contains_key(&key) {
            let st = Style {
                px: px.round() as i32,
                weight,
            };
            let face = mono_face_for(&s);
            let (tw, th) = measure_face(&s, &st, face);
            let Some(bmp) = render_face(&s, &st, face, tw + 2, th) else {
                return;
            };
            let Ok(surf) = self
                .gfx
                .surface_from_bgra(bmp.w, bmp.h, &recolor(&bmp, rgb))
            else {
                return;
            };
            self.text_cache
                .insert(key.clone(), (surf, bmp.w as f32, bmp.h as f32));
        }
        if let Some((surf, w, h)) = self.text_cache.get(&key) {
            self.place(surf, x, cy - h / 2.0, *w, *h);
        }
    }

    fn glyph(&self, g: &str, px: f32, rgb: [u8; 3], cx: f32, cy: f32) {
        let st = Style {
            px: px.round() as i32,
            weight: 400,
        };
        let box_px = (px * 1.6).round() as i32;
        let Some(bmp) = render_icon(g, &st, box_px, box_px) else {
            return;
        };
        if let Ok(s) = self
            .gfx
            .surface_from_bgra(bmp.w, bmp.h, &recolor(&bmp, rgb))
        {
            let (w, h) = (bmp.w as f32, bmp.h as f32);
            self.place(&s, cx - w / 2.0, cy - h / 2.0, w, h);
        }
    }

    fn icon(&mut self, path: &str) -> Option<CompositionDrawingSurface> {
        if let Some(c) = self.icon_cache.get(path) {
            return c.clone();
        }
        if self.icons.requests.send(path.to_owned()).is_ok() {
            self.icon_cache.insert(path.to_owned(), None);
        }
        None
    }

    fn receive_icons(&mut self) {
        let got: Vec<_> = self.icons.results.try_iter().collect();
        let mut any = false;
        for (path, bmp) in got {
            let s = bmp.and_then(|b| self.gfx.surface_from_bgra(b.w, b.h, &b.bgra).ok());
            any |= s.is_some();
            self.icon_cache.insert(path, s);
        }
        if any {
            self.render();
        }
    }

    fn render(&mut self) {
        if let Ok(k) = self.ui.Children() {
            let _ = k.RemoveAll();
        }
        self.hits.clear();
        let u = self.u;
        let pal = self.pal;
        let (fw, fh) = (W * u, H * u);
        let left = fw / 2.0;
        let pad = 20.0 * u;

        // Search field over the wallpaper.
        let sb = (pad, pad, left - 2.0 * pad, 48.0 * u);
        self.rr(sb, 8.0 * u, col(pal.fill, 225));
        let cy = sb.1 + sb.3 / 2.0;
        self.glyph("\u{E721}", 13.0 * u, pal.text, sb.0 + 22.0 * u, cy);
        let tx = sb.0 + 42.0 * u;
        let tmax = sb.2 - 54.0 * u;
        if self.query.is_empty() {
            let hint = match self.tab {
                Tab::Apps => "Search",
                Tab::Windows => "Search windows",
                Tab::Run => "Run a command",
            };
            let dim = mix(pal.text, pal.fill, 0.45);
            self.text(hint, 14.0 * u, 500, dim, tx, cy, tmax);
        } else {
            let q = format!("{}_", self.query);
            // Keep the end of a long query in view.
            let shown = tail_fit(&q, 14.0 * u, 500, tmax);
            self.text(&shown, 14.0 * u, 500, pal.text, tx, cy, tmax);
        }

        // Tabs along the bottom.
        let gap = 12.0 * u;
        let th = 46.0 * u;
        let tw = (left - 2.0 * pad - 2.0 * gap) / 3.0;
        let ty = fh - pad - th;
        for (i, (t, name)) in TABS.iter().enumerate() {
            let r = (pad + i as f32 * (tw + gap), ty, tw, th);
            let on = *t == self.tab;
            let (bg, fg) = if on {
                (col(pal.edge, 255), pal.fill)
            } else {
                (col(pal.fill, 225), pal.text)
            };
            self.rr(r, 7.0 * u, bg);
            let st = Style {
                px: (13.0 * u).round() as i32,
                weight: 600,
            };
            let w = measure_face(name, &st, mono_face_for(name)).0 as f32;
            self.text(
                name,
                13.0 * u,
                600,
                fg,
                r.0 + (r.2 - w) / 2.0,
                r.1 + r.3 / 2.0,
                r.2,
            );
            self.hits.push((r, Hit::Tab(*t)));
        }

        // Results on the right.
        let lx = left + 14.0 * u;
        let lw = fw - left - 28.0 * u;
        let top = 16.0 * u;
        let rh = ROW_H * u;
        if self.rows.is_empty() {
            let msg = match self.tab {
                Tab::Run => "Type a command, then press Enter",
                Tab::Windows => "No open windows",
                Tab::Apps => "No matches",
            };
            let dim = mix(pal.text, pal.fill, 0.45);
            self.text(msg, 13.0 * u, 500, dim, lx + 22.0 * u, top + rh / 2.0, lw);
            return;
        }
        let vis = self.visible_rows();
        let end = (self.scroll + vis).min(self.rows.len());
        for i in self.scroll..end {
            let y = top + (i - self.scroll) as f32 * rh;
            let r = (lx, y, lw, rh - 4.0 * u);
            let on = i == self.sel;
            if on {
                self.rr(r, 8.0 * u, col(pal.edge, 235));
            }
            let fg = if on { pal.fill } else { pal.text };
            let cy = r.1 + r.3 / 2.0;
            let isz = 26.0 * u;
            let icon = self.rows[i].icon.clone();
            match icon.and_then(|p| self.icon(&p)) {
                Some(s) => self.place(&s, r.0 + 16.0 * u, cy - isz / 2.0, isz, isz),
                None => {
                    let g = match self.rows[i].target {
                        Target::Command(_) => "\u{E756}",
                        Target::Window(_) => "\u{E737}",
                        Target::App(_) => "\u{E71D}",
                    };
                    self.glyph(g, 15.0 * u, fg, r.0 + 16.0 * u + isz / 2.0, cy);
                }
            }
            let title = self.rows[i].title.clone();
            self.text(
                &title,
                13.5 * u,
                500,
                fg,
                r.0 + 58.0 * u,
                cy,
                r.2 - 72.0 * u,
            );
            self.hits.push((r, Hit::Row(i)));
        }
        // A thin scroll indicator when the list runs past the panel.
        let n = self.rows.len();
        if n > vis {
            let track = fh - 2.0 * top;
            let bar = (track * vis as f32 / n as f32).max(24.0 * u);
            let y = top + (track - bar) * self.scroll as f32 / (n - vis) as f32;
            self.rr((fw - 9.0 * u, y, 3.0 * u, bar), 1.5 * u, col(pal.edge, 120));
        }
    }

    fn hit(&self, x: f32, y: f32) -> Option<Hit> {
        self.hits
            .iter()
            .find(|(r, _)| inside(*r, x, y))
            .map(|(_, h)| *h)
    }

    /// Handle a key; returns what to launch, or `Err(())` to close.
    fn key(&mut self, vk: u16) -> Result<Option<Target>, ()> {
        match vk {
            v if v == VK_ESCAPE.0 => return Err(()),
            v if v == VK_RETURN.0 => return Ok(self.chosen()),
            v if v == VK_UP.0 => self.move_sel(-1),
            v if v == VK_DOWN.0 => self.move_sel(1),
            v if v == VK_PRIOR.0 => self.move_sel(-(self.visible_rows() as i32)),
            v if v == VK_NEXT.0 => self.move_sel(self.visible_rows() as i32),
            v if v == VK_HOME.0 && key_down(VK_CONTROL.0) => self.move_sel(-(1 << 20)),
            v if v == VK_END.0 && key_down(VK_CONTROL.0) => self.move_sel(1 << 20),
            v if v == VK_TAB.0 => self.next_tab(key_down(VK_SHIFT.0)),
            v if v == VK_BACK.0 => {
                if key_down(VK_CONTROL.0) {
                    self.query.clear();
                } else {
                    self.query.pop();
                }
                self.rebuild();
                self.render();
            }
            _ => {}
        }
        Ok(None)
    }

    fn type_char(&mut self, c: char) {
        if c.is_control() || self.query.chars().count() >= 200 {
            return;
        }
        self.query.push(c);
        self.rebuild();
        self.render();
    }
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

fn mix(a: [u8; 3], b: [u8; 3], t: f32) -> [u8; 3] {
    let m = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    [m(a[0], b[0]), m(a[1], b[1]), m(a[2], b[2])]
}

fn width(s: &str, px: f32, weight: i32) -> f32 {
    let st = Style {
        px: px.round() as i32,
        weight,
    };
    measure_face(s, &st, mono_face_for(s)).0 as f32
}

/// `s` cut down with an ellipsis at the end to fit `max` pixels.
fn fit(s: &str, px: f32, weight: i32, max: f32) -> String {
    if width(s, px, weight) <= max {
        return s.to_string();
    }
    let mut chars: Vec<char> = s.chars().collect();
    while chars.len() > 1 {
        chars.pop();
        let t: String = chars.iter().collect::<String>() + "\u{2026}";
        if width(&t, px, weight) <= max {
            return t;
        }
    }
    s.to_string()
}

/// The end of `s` that fits `max` pixels, with a leading ellipsis.
fn tail_fit(s: &str, px: f32, weight: i32, max: f32) -> String {
    if width(s, px, weight) <= max {
        return s.to_string();
    }
    let mut chars: Vec<char> = s.chars().collect();
    while chars.len() > 1 {
        chars.remove(0);
        let t: String = std::iter::once('\u{2026}')
            .chain(chars.iter().copied())
            .collect();
        if width(&t, px, weight) <= max {
            return t;
        }
    }
    s.to_string()
}

fn xy(lp: LPARAM) -> (f32, f32) {
    (
        (lp.0 & 0xFFFF) as i16 as f32,
        ((lp.0 >> 16) & 0xFFFF) as i16 as f32,
    )
}

/// Close, then launch `t` once the launcher is gone.
fn finish(t: Option<Target>) {
    if let Some(t) = t {
        close();
        perform(t);
    }
}

unsafe extern "system" fn proc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match m {
        WM_ICONS => {
            with(Launcher::receive_icons);
            LRESULT(0)
        }
        WM_WALL => {
            with(Launcher::receive_wallpaper);
            LRESULT(0)
        }
        WM_KEYDOWN | WM_SYSKEYDOWN => {
            match with(|l| l.key(wp.0 as u16)) {
                Some(Err(())) => close(),
                Some(Ok(t)) => finish(t),
                None => {}
            }
            LRESULT(0)
        }
        WM_CHAR => {
            if let Some(c) = char::from_u32(wp.0 as u32) {
                with(|l| l.type_char(c));
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let (x, y) = xy(lp);
            with(|l| {
                // Offsets are inside the 1px border.
                let line = l.u.max(1.0);
                if let Some(Hit::Row(i)) = l.hit(x - line, y - line) {
                    if i != l.sel {
                        l.sel = i;
                        l.render();
                    }
                }
            });
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let delta = ((wp.0 >> 16) & 0xFFFF) as i16 as i32;
            with(|l| l.scroll_by(if delta > 0 { -3 } else { 3 }));
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let (x, y) = xy(lp);
            let t = with(|l| {
                let line = l.u.max(1.0);
                match l.hit(x - line, y - line) {
                    Some(Hit::Row(i)) => {
                        l.sel = i;
                        l.chosen()
                    }
                    Some(Hit::Tab(t)) => {
                        l.set_tab(t);
                        None
                    }
                    None => None,
                }
            });
            finish(t.flatten());
            LRESULT(0)
        }
        WM_ACTIVATE => {
            if (wp.0 & 0xFFFF) as u32 == WA_INACTIVE {
                close();
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(h, m, wp, lp),
    }
}
