//! Wallpaper picker: a full-screen deck of wallpaper cards fanned out along the
//! bottom of the screen, with the front card previewed behind it. Each card
//! shows the palette its wallpaper would theme the desktop with; choosing one
//! sets the Windows wallpaper and switches to the "From wallpaper" theme.

use crate::popup::Popup;
use crate::prefs;
use azr_core::deck::{out_cubic, Deck, Slot, SIDE};
use azr_core::theme::Theme;
use azr_core::wallpalette::{self, Palette};
use azr_platform::icons::Bitmap;
use azr_platform::text::{measure, render, Style};
use azr_platform::{log, wallpaper, wic};
use azr_ui::gfx::Gfx;
use azr_ui::glass::GlassParams;
use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::time::Instant;
use windows::core::w;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::UI::Color;
use windows::UI::Composition::{
    CompositionDrawingSurface, CompositionStretch, Compositor, ContainerVisual, SpriteVisual,
};
use windows_numerics::{Vector2, Vector3};

const WM_THUMB: u32 = WM_APP + 150;
const WM_BIG: u32 = WM_APP + 151;
/// One display frame, posted by the frame pump.
const WM_FRAME: u32 = WM_APP + 152;
const T_SETTLE: usize = 2;
const TURN_MS: f32 = 380.0;
const DEAL_MS: f32 = 620.0;
const PEEK_MS: f32 = 300.0;
const CHOOSE_MS: f32 = 460.0;
const THUMB_PX: u32 = 420;

struct Card {
    path: PathBuf,
    name: String,
    meta: String,
    palette: Option<Palette>,
    surface: Option<CompositionDrawingSurface>,
    root: ContainerVisual,
    ring: SpriteVisual,
    thumb: SpriteVisual,
    chips: Vec<SpriteVisual>,
    hex: Option<SpriteVisual>,
}

struct Picker {
    popup: Popup,
    comp: Compositor,
    gfx: Gfx,
    deck: Deck,
    pal: Theme,
    cards: Vec<Card>,
    backdrop: SpriteVisual,
    deck_layer: ContainerVisual,
    header: ContainerVisual,
    front: usize,
    pos: f32,
    from: f32,
    target: f32,
    turn_start: Instant,
    opened: Instant,
    peek: bool,
    peek_v: f32,
    peek_from: f32,
    peek_start: Instant,
    choosing: Option<(usize, Instant)>,
    wheel: (i32, Instant),
    drag: Option<(f32, f32, bool)>,
    thumbs: Receiver<(usize, Bitmap, Palette)>,
    bigs: (Sender<(usize, Bitmap)>, Receiver<(usize, Bitmap)>),
}

thread_local! {
    static PICK: RefCell<Option<Picker>> = const { RefCell::new(None) };
}

fn with<R>(f: impl FnOnce(&mut Picker) -> R) -> Option<R> {
    PICK.with(|c| c.try_borrow_mut().ok()?.as_mut().map(f))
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

fn hex(c: [u8; 3]) -> String {
    format!("#{:02X}{:02X}{:02X}", c[0], c[1], c[2])
}

/// The frame pump is running.
static PUMPING: AtomicBool = AtomicBool::new(false);
/// A frame message is waiting to be handled; no new one is posted until it is.
static FRAME_DUE: AtomicBool = AtomicBool::new(false);
/// Bumped for each new pump thread, so an older one stops.
static PUMP_GEN: AtomicU64 = AtomicU64::new(0);

/// Drive the animation once per display refresh: a thread waits for each
/// composited frame (DwmFlush) and posts `WM_FRAME`, so cards move in step
/// with the screen instead of a coarse 15 ms timer.
fn pump(hwnd: HWND) {
    if PUMPING.swap(true, Ordering::Relaxed) {
        return;
    }
    FRAME_DUE.store(false, Ordering::Relaxed);
    let mine = PUMP_GEN.fetch_add(1, Ordering::Relaxed) + 1;
    let h = hwnd.0 as isize;
    std::thread::spawn(move || {
        let current = || PUMP_GEN.load(Ordering::Relaxed) == mine;
        while PUMPING.load(Ordering::Relaxed) && current() {
            if unsafe { windows::Win32::Graphics::Dwm::DwmFlush() }.is_err() {
                std::thread::sleep(std::time::Duration::from_millis(8));
            }
            if current() && !FRAME_DUE.swap(true, Ordering::Relaxed) {
                let ok = unsafe {
                    PostMessageW(Some(HWND(h as *mut _)), WM_FRAME, WPARAM(0), LPARAM(0))
                };
                if ok.is_err() && current() {
                    // The picker's window is gone.
                    PUMPING.store(false, Ordering::Relaxed);
                }
            }
        }
    });
}

fn post(hwnd: isize, msg: u32) {
    unsafe {
        let _ = PostMessageW(Some(HWND(hwnd as *mut _)), msg, WPARAM(0), LPARAM(0));
    }
}

fn com_thread(f: impl FnOnce() + Send + 'static) {
    std::thread::spawn(move || unsafe {
        use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};
        let ok = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
        f();
        if ok {
            CoUninitialize();
        }
    });
}

fn meta_of(path: &std::path::Path) -> String {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_uppercase();
    let size = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    let size = if size >= 1 << 20 {
        format!("{:.1} MB", size as f64 / (1u64 << 20) as f64)
    } else {
        format!("{} KB", size / 1024)
    };
    format!("{ext} \u{00B7} {size}")
}

/// Open the picker, or close it when it is already open.
pub fn toggle(comp: &Compositor) {
    if PICK.with(|c| c.borrow().is_some()) {
        close();
        return;
    }
    let paths = wallpaper::list();
    if paths.is_empty() {
        azr_platform::launch::open(&wallpaper::folder().to_string_lossy());
        return;
    }
    let hwnd = match Picker::open(comp, paths) {
        Ok(p) => {
            let h = p.popup.hwnd;
            PICK.with(|c| *c.borrow_mut() = Some(p));
            h
        }
        Err(e) => {
            log::line("wallpick", &format!("open failed: {e}"));
            return;
        }
    };
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
        pump(hwnd);
    }
    with(|p| {
        p.layout();
        p.request_big();
    });
}

fn close() {
    let Some(p) = PICK.with(|c| c.try_borrow_mut().ok().and_then(|mut b| b.take())) else {
        return;
    };
    unsafe {
        PUMPING.store(false, Ordering::Relaxed);
        let _ = KillTimer(Some(p.popup.hwnd), T_SETTLE);
        let _ = DestroyWindow(p.popup.hwnd);
    }
}

impl Picker {
    fn open(comp: &Compositor, paths: Vec<PathBuf>) -> windows_core::Result<Picker> {
        let display = crate::display::selected();
        let (ox, oy) = display.origin();
        let (sw, sh) = display.size();
        let mut popup = Popup::new_with(
            comp,
            w!("AzrWallPick"),
            Some(proc),
            WINDOW_EX_STYLE(0),
            GlassParams::dark((10.0, 10.0), 0.0),
            true,
        )?;
        popup.set_rect(ox, oy, sw, sh)?;
        popup.panel.set_rect(0.0, 0.0, 0.0, 0.0)?;
        let gfx = Gfx::shared(comp)?;
        let deck = Deck::new(sw as f32, sh as f32);
        let pal = azr_core::theme::bar_palette(&prefs::get());
        let root = popup.content.clone();

        let backdrop = comp.CreateSpriteVisual()?;
        backdrop.SetSize(Vector2 {
            X: sw as f32,
            Y: sh as f32,
        })?;
        backdrop.SetBrush(&comp.CreateColorBrushWithColor(col(pal.fill, 255))?)?;
        root.Children()?.InsertAtTop(&backdrop)?;
        let scrim = comp.CreateSpriteVisual()?;
        scrim.SetSize(Vector2 {
            X: sw as f32,
            Y: sh as f32,
        })?;
        scrim.SetBrush(&comp.CreateColorBrushWithColor(Color {
            A: 140,
            R: 0,
            G: 0,
            B: 0,
        })?)?;
        root.Children()?.InsertAtTop(&scrim)?;
        let header = comp.CreateContainerVisual()?;
        root.Children()?.InsertAtTop(&header)?;
        let deck_layer = comp.CreateContainerVisual()?;
        root.Children()?.InsertAtTop(&deck_layer)?;

        let current = wallpaper::current();
        let start = current
            .as_ref()
            .and_then(|c| paths.iter().position(|p| p == c))
            .unwrap_or(0);

        // Thumbnails load nearest-first on a worker thread.
        let (tx, thumbs) = channel();
        let hwnd = popup.hwnd.0 as isize;
        let mut order: Vec<(usize, PathBuf)> = paths.iter().cloned().enumerate().collect();
        order.sort_by_key(|(i, _)| (*i as i64 - start as i64).abs());
        com_thread(move || {
            for (i, path) in order {
                let Some(bmp) = wic::decode_file_fit(&path.to_string_lossy(), THUMB_PX) else {
                    continue;
                };
                let palette = wallpalette::extract(&bmp.bgra);
                if tx.send((i, bmp, palette)).is_err() {
                    break;
                }
                post(hwnd, WM_THUMB);
            }
        });

        let now = Instant::now();
        let mut p = Picker {
            popup,
            comp: comp.clone(),
            gfx,
            deck,
            pal,
            cards: Vec::new(),
            backdrop,
            deck_layer,
            header,
            front: usize::MAX,
            pos: start as f32,
            from: start as f32,
            target: start as f32,
            turn_start: now,
            opened: now,
            peek: false,
            peek_v: 0.0,
            peek_from: 0.0,
            peek_start: now,
            choosing: None,
            wheel: (0, now),
            drag: None,
            thumbs,
            bigs: channel(),
        };
        for path in paths {
            let card = p.make_card(path)?;
            p.cards.push(card);
        }
        Ok(p)
    }

    // ---- drawing helpers ----

    fn rr(
        &self,
        parent: &ContainerVisual,
        r: (f32, f32, f32, f32),
        radius: f32,
        c: Color,
    ) -> windows_core::Result<SpriteVisual> {
        let v = self.comp.CreateSpriteVisual()?;
        v.SetSize(Vector2 { X: r.2, Y: r.3 })?;
        v.SetOffset(Vector3 {
            X: r.0,
            Y: r.1,
            Z: 0.0,
        })?;
        v.SetBrush(&self.comp.CreateColorBrushWithColor(c)?)?;
        if radius > 0.0 {
            let g = self.comp.CreateRoundedRectangleGeometry()?;
            g.SetSize(Vector2 { X: r.2, Y: r.3 })?;
            g.SetCornerRadius(Vector2 {
                X: radius,
                Y: radius,
            })?;
            let clip = self.comp.CreateGeometricClip()?;
            clip.SetGeometry(&g)?;
            v.SetClip(&clip)?;
        }
        parent.Children()?.InsertAtTop(&v)?;
        Ok(v)
    }

    /// Draw `s` at `(x, y)`; returns the sprite and its width.
    #[allow(clippy::too_many_arguments)]
    fn text(
        &self,
        parent: &ContainerVisual,
        s: &str,
        px: f32,
        weight: i32,
        rgb: [u8; 3],
        x: f32,
        y: f32,
        op: f32,
    ) -> Option<(SpriteVisual, f32)> {
        let st = Style {
            px: px.round() as i32,
            weight,
        };
        let (tw, th) = measure(s, &st);
        let bmp = render(s, &st, tw + 2, th)?;
        let surf = self
            .gfx
            .surface_from_bgra(bmp.w, bmp.h, &recolor(&bmp, rgb))
            .ok()?;
        let go = || -> windows_core::Result<SpriteVisual> {
            let b = self.comp.CreateSurfaceBrushWithSurface(&surf)?;
            b.SetStretch(CompositionStretch::None)?;
            let v = self.comp.CreateSpriteVisual()?;
            v.SetBrush(&b)?;
            v.SetSize(Vector2 {
                X: bmp.w as f32,
                Y: bmp.h as f32,
            })?;
            v.SetOffset(Vector3 {
                X: x.round(),
                Y: y.round(),
                Z: 0.0,
            })?;
            v.SetOpacity(op)?;
            parent.Children()?.InsertAtTop(&v)?;
            Ok(v)
        };
        go().ok().map(|v| (v, bmp.w as f32))
    }

    /// `s` cut down with an ellipsis to fit `max` pixels.
    fn fit(s: &str, px: f32, weight: i32, max: f32) -> String {
        let st = Style {
            px: px.round() as i32,
            weight,
        };
        if (measure(s, &st).0 as f32) <= max {
            return s.to_string();
        }
        let mut chars: Vec<char> = s.chars().collect();
        while chars.len() > 1 {
            chars.pop();
            let t: String = chars.iter().collect::<String>() + "\u{2026}";
            if (measure(&t, &st).0 as f32) <= max {
                return t;
            }
        }
        s.to_string()
    }

    fn thumb_h(&self) -> f32 {
        (self.deck.card_h * 0.6).round()
    }

    fn make_card(&self, path: PathBuf) -> windows_core::Result<Card> {
        let (u, cw, ch) = (self.deck.u, self.deck.card_w, self.deck.card_h);
        let pal = self.pal;
        let root = self.comp.CreateContainerVisual()?;
        root.SetSize(Vector2 { X: cw, Y: ch })?;
        root.SetCenterPoint(Vector3 {
            X: cw / 2.0,
            Y: ch / 2.0,
            Z: 0.0,
        })?;
        let ring = self.rr(
            &root,
            (-4.0 * u, -4.0 * u, cw + 8.0 * u, ch + 8.0 * u),
            16.0 * u,
            col(pal.accent, 255),
        )?;
        ring.SetOpacity(0.0)?;
        self.rr(&root, (0.0, 0.0, cw, ch), 12.0 * u, col(pal.edge, 200))?;
        let line = (1.5 * u).max(1.0);
        self.rr(
            &root,
            (line, line, cw - 2.0 * line, ch - 2.0 * line),
            12.0 * u - line,
            col(pal.fill, 255),
        )?;
        let pad = 8.0 * u;
        let th = self.thumb_h();
        let thumb = self.rr(
            &root,
            (pad, pad, cw - 2.0 * pad, th),
            7.0 * u,
            col(pal.edge, 40),
        )?;
        let name = path
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_default();
        let label = Self::fit(&name, 12.5 * u, 700, cw - 20.0 * u);
        let name_y = pad + th + 9.0 * u;
        self.text(
            &root,
            &label,
            12.5 * u,
            700,
            pal.text,
            10.0 * u,
            name_y,
            1.0,
        );
        let chip = 15.0 * u;
        let chips_y = name_y + 24.0 * u;
        let mut chips = Vec::new();
        for i in 0..4 {
            chips.push(self.rr(
                &root,
                (10.0 * u + i as f32 * (chip + 5.0 * u), chips_y, chip, chip),
                3.0 * u,
                col(pal.edge, 50),
            )?);
        }
        let meta = meta_of(&path);
        self.text(
            &root,
            &meta,
            10.0 * u,
            500,
            pal.text,
            10.0 * u,
            ch - 24.0 * u,
            0.55,
        );
        Ok(Card {
            path,
            name,
            meta,
            palette: None,
            surface: None,
            root,
            ring,
            thumb,
            chips,
            hex: None,
        })
    }

    fn set_thumb(&mut self, i: usize, bmp: &Bitmap, palette: Palette) {
        let Ok(surf) = self.gfx.surface_from_bgra(bmp.w, bmp.h, &bmp.bgra) else {
            return;
        };
        let u = self.deck.u;
        let chips_y = 8.0 * u + self.thumb_h() + 9.0 * u + 24.0 * u;
        let text = self.pal.text;
        let hex_v = self
            .text(
                &self.cards[i].root,
                &hex(palette[1]),
                10.0 * u,
                600,
                text,
                10.0 * u + 4.0 * (15.0 * u + 5.0 * u) + 3.0 * u,
                chips_y + 1.0 * u,
                0.75,
            )
            .map(|v| v.0);
        let c = &mut self.cards[i];
        if let Ok(b) = self.comp.CreateSurfaceBrushWithSurface(&surf) {
            let _ = b.SetStretch(CompositionStretch::UniformToFill);
            let _ = c.thumb.SetBrush(&b);
        }
        for (k, chip) in c.chips.iter().enumerate() {
            // Shown in theme order: background, border, accent, text.
            let rgb = palette[[0, 1, 3, 2][k]];
            if let Ok(b) = self.comp.CreateColorBrushWithColor(col(rgb, 255)) {
                let _ = chip.SetBrush(&b);
            }
        }
        if let Some(old) = c.hex.take() {
            if let Ok(k) = c.root.Children() {
                let _ = k.Remove(&old);
            }
        }
        c.hex = hex_v;
        c.palette = Some(palette);
        c.surface = Some(surf);
        if i == self.front {
            self.show_backdrop(None);
        }
    }

    fn show_backdrop(&self, big: Option<&CompositionDrawingSurface>) {
        let Some(card) = self.cards.get(self.front) else {
            return;
        };
        let Some(surf) = big.or(card.surface.as_ref()) else {
            return;
        };
        if let Ok(b) = self.comp.CreateSurfaceBrushWithSurface(surf) {
            let _ = b.SetStretch(CompositionStretch::UniformToFill);
            let _ = self.backdrop.SetBrush(&b);
        }
    }

    fn draw_header(&self) {
        if let Ok(k) = self.header.Children() {
            let _ = k.RemoveAll();
        }
        let Some(card) = self.cards.get(self.front) else {
            return;
        };
        let u = self.deck.u;
        let pal = self.pal;
        let (x, y) = (44.0 * u, 40.0 * u);
        self.text(
            &self.header,
            "WALLPAPERS",
            12.0 * u,
            700,
            pal.edge,
            x,
            y,
            1.0,
        );
        let name = Self::fit(&card.name, 26.0 * u, 700, self.deck.w * 0.5);
        self.text(
            &self.header,
            &name,
            26.0 * u,
            700,
            pal.text,
            x,
            y + 20.0 * u,
            1.0,
        );
        let count = format!("{} / {}   {}", self.front + 1, self.cards.len(), card.meta);
        self.text(
            &self.header,
            &count,
            12.0 * u,
            600,
            pal.accent,
            x,
            y + 58.0 * u,
            1.0,
        );
        let hint = "\u{2190} \u{2192} browse   enter set   r random   space peek   esc close";
        let st = Style {
            px: (11.0 * u).round() as i32,
            weight: 500,
        };
        let hw = measure(hint, &st).0 as f32;
        self.text(
            &self.header,
            hint,
            11.0 * u,
            500,
            pal.text,
            self.deck.w - 44.0 * u - hw,
            y + 4.0 * u,
            0.6,
        );
    }

    // ---- motion ----

    fn visible(&self, i: usize) -> bool {
        (i as f32 - self.front as f32).abs() <= SIDE + 1.0
    }

    /// Restack the visible cards: the front card on top, farther ones beneath.
    fn restack(&self) {
        let Ok(kids) = self.deck_layer.Children() else {
            return;
        };
        let _ = kids.RemoveAll();
        let mut idx: Vec<usize> = (0..self.cards.len()).filter(|i| self.visible(*i)).collect();
        idx.sort_by_key(|i| std::cmp::Reverse((*i as i64 - self.front as i64).abs()));
        for i in idx {
            let _ = kids.InsertAtTop(&self.cards[i].root);
        }
    }

    fn turn_to(&mut self, target: f32) {
        let n = self.cards.len() as f32;
        let target = target.clamp(0.0, (n - 1.0).max(0.0));
        if (target - self.target).abs() < 1e-3 && (self.pos - target).abs() < 1e-3 {
            return;
        }
        self.from = self.pos;
        self.target = target;
        self.turn_start = Instant::now();
        self.start_timer();
    }

    fn step(&mut self, d: i32) {
        let base = self.target.round();
        self.turn_to(base + d as f32);
    }

    fn set_peek(&mut self, on: bool) {
        self.peek = on;
        self.peek_from = self.peek_v;
        self.peek_start = Instant::now();
        self.start_timer();
    }

    fn start_timer(&self) {
        pump(self.popup.hwnd);
    }

    fn request_big(&mut self) {
        let i = self.front;
        let Some(card) = self.cards.get(i) else {
            return;
        };
        let path = card.path.clone();
        let px = (self.deck.w.max(self.deck.h) as u32).min(2560);
        let tx = self.bigs.0.clone();
        let hwnd = self.popup.hwnd.0 as isize;
        com_thread(move || {
            if let Some(b) = wic::decode_file_fit(&path.to_string_lossy(), px) {
                if tx.send((i, b)).is_ok() {
                    post(hwnd, WM_BIG);
                }
            }
        });
    }

    /// Advance animations and place every card; false once everything has settled.
    fn layout(&mut self) -> bool {
        let now = Instant::now();
        let ms = |t: Instant| now.duration_since(t).as_secs_f32() * 1000.0;
        let mut busy = false;

        let e = out_cubic(ms(self.turn_start) / TURN_MS);
        self.pos = self.from + (self.target - self.from) * e;
        busy |= e < 1.0;

        let deal = out_cubic(ms(self.opened) / DEAL_MS);
        busy |= deal < 1.0;

        let pe = out_cubic(ms(self.peek_start) / PEEK_MS);
        let goal = if self.peek { 1.0 } else { 0.0 };
        self.peek_v = self.peek_from + (goal - self.peek_from) * pe;
        busy |= pe < 1.0;

        let choose = self
            .choosing
            .map(|(i, t)| (i, out_cubic(ms(t) / CHOOSE_MS), ms(t) >= CHOOSE_MS));
        busy |= choose.is_some();

        let front = (self.pos.round().max(0.0) as usize).min(self.cards.len().saturating_sub(1));
        if front != self.front {
            self.front = front;
            self.restack();
            self.draw_header();
            self.show_backdrop(None);
            unsafe {
                SetTimer(Some(self.popup.hwnd), T_SETTLE, 140, None);
            }
        }

        let d = self.deck;
        let drop = (1.0 - deal) * d.card_h * 1.8 + self.peek_v * d.card_h * 1.9;
        for i in 0..self.cards.len() {
            if !self.visible(i) {
                continue;
            }
            let k = i as f32 - self.pos;
            let mut s: Slot = d.slot(k);
            s.opacity *= deal;
            let near = (1.0 - k.abs()).max(0.0);
            if let Some((ci, t, _)) = choose {
                if ci == i {
                    let mid = (0.5 * d.h / d.card_h).clamp(1.4, 2.4);
                    s.cx += (d.w / 2.0 - s.cx) * t;
                    s.cy += (d.h / 2.0 - s.cy) * t;
                    s.angle *= 1.0 - t;
                    s.scale += (mid - s.scale) * t;
                } else {
                    s.opacity *= 1.0 - t;
                }
            }
            let c = &self.cards[i];
            let _ = c.root.SetOffset(Vector3 {
                X: s.cx - d.card_w / 2.0,
                Y: s.cy - d.card_h / 2.0 + drop,
                Z: 0.0,
            });
            let _ = c.root.SetRotationAngleInDegrees(s.angle);
            let _ = c.root.SetScale(Vector3 {
                X: s.scale,
                Y: s.scale,
                Z: 1.0,
            });
            let _ = c.root.SetOpacity(s.opacity);
            let _ = c.ring.SetOpacity(near * 0.9);
        }
        if let Some((_, t, _)) = choose {
            let _ = self.header.SetOpacity(1.0 - t);
        }
        busy
    }

    fn hit(&self, x: f32, y: f32) -> Option<usize> {
        let mut idx: Vec<usize> = (0..self.cards.len()).filter(|i| self.visible(*i)).collect();
        idx.sort_by_key(|i| (*i as i64 - self.front as i64).abs());
        let drop = self.peek_v * self.deck.card_h * 1.9;
        idx.into_iter().find(|i| {
            let s = self.deck.slot(*i as f32 - self.pos);
            self.deck.hits(&s, x, y - drop)
        })
    }

    /// Set the wallpaper and theme the desktop from its colours, then close.
    fn choose(&mut self, i: usize) {
        if self.choosing.is_some() {
            return;
        }
        let Some(card) = self.cards.get(i) else {
            return;
        };
        let path = card.path.clone();
        let palette = card.palette.or_else(|| {
            wic::decode_file_fit(&path.to_string_lossy(), THUMB_PX)
                .map(|b| wallpalette::extract(&b.bgra))
        });
        log::line("wallpick", &format!("set {}", path.display()));
        // Reveal the new wallpaper once the picker has gone; the theme follows it.
        crate::walltrans::start(&self.comp, path, palette, CHOOSE_MS as u64 + 60);
        if i != self.front {
            self.pos = i as f32;
            self.target = i as f32;
        }
        self.choosing = Some((i, Instant::now()));
        self.start_timer();
    }

    fn random(&mut self) {
        let n = self.cards.len();
        if n < 2 {
            return;
        }
        let seed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos() as usize)
            .unwrap_or(7);
        let mut r = seed % n;
        if r == self.front {
            r = (r + 1 + seed / 7 % (n - 1)) % n;
        }
        self.turn_to(r as f32);
    }

    fn key(&mut self, vk: u32) -> bool {
        match vk {
            0x25 | 0x26 => self.step(-1),
            0x27 | 0x28 => self.step(1),
            0x21 => self.step(-(SIDE as i32)),
            0x22 => self.step(SIDE as i32),
            0x24 => self.turn_to(0.0),
            0x23 => self.turn_to(self.cards.len() as f32),
            0x52 => self.random(),
            0x20 => self.set_peek(!self.peek),
            0x0D => self.choose(self.front),
            0x1B => return false,
            _ => {}
        }
        true
    }
}

fn xy(lp: LPARAM) -> (f32, f32) {
    (
        (lp.0 & 0xFFFF) as i16 as f32,
        ((lp.0 >> 16) & 0xFFFF) as i16 as f32,
    )
}

unsafe extern "system" fn proc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match m {
        WM_FRAME => {
            FRAME_DUE.store(false, Ordering::Relaxed);
            let state = with(|p| {
                let busy = p.layout();
                (
                    busy,
                    p.choosing
                        .is_some_and(|(_, t)| t.elapsed().as_secs_f32() * 1000.0 >= CHOOSE_MS),
                )
            });
            match state {
                Some((_, true)) => close(),
                Some((false, _)) => PUMPING.store(false, Ordering::Relaxed),
                _ => {}
            }
            LRESULT(0)
        }
        WM_TIMER if wp.0 == T_SETTLE => {
            let _ = KillTimer(Some(h), T_SETTLE);
            with(|p| p.request_big());
            LRESULT(0)
        }
        WM_THUMB => {
            with(|p| {
                while let Ok((i, bmp, pal)) = p.thumbs.try_recv() {
                    if i < p.cards.len() {
                        p.set_thumb(i, &bmp, pal);
                    }
                }
            });
            LRESULT(0)
        }
        WM_BIG => {
            with(|p| {
                while let Ok((i, bmp)) = p.bigs.1.try_recv() {
                    if i == p.front {
                        if let Ok(s) = p.gfx.surface_from_bgra(bmp.w, bmp.h, &bmp.bgra) {
                            p.show_backdrop(Some(&s));
                        }
                    }
                }
            });
            LRESULT(0)
        }
        WM_KEYDOWN | WM_SYSKEYDOWN => {
            if with(|p| p.key(wp.0 as u32)) == Some(false) {
                close();
            }
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let delta = ((wp.0 >> 16) & 0xFFFF) as i16 as i32;
            with(|p| {
                if p.wheel.1.elapsed().as_millis() > 400 {
                    p.wheel.0 = 0;
                }
                p.wheel = (p.wheel.0 + delta, Instant::now());
                while p.wheel.0.abs() >= 120 {
                    let d = if p.wheel.0 > 0 { -1 } else { 1 };
                    p.wheel.0 += d * 120;
                    p.step(d);
                }
            });
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let (x, _) = xy(lp);
            with(|p| p.drag = Some((x, p.pos, false)));
            SetCapture(h);
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let (x, _) = xy(lp);
            with(|p| {
                if let Some((sx, start, moved)) = p.drag {
                    let dx = x - sx;
                    if moved || dx.abs() > 6.0 * p.deck.u {
                        p.drag = Some((sx, start, true));
                        let n = p.cards.len() as f32;
                        let v = (start - dx / (150.0 * p.deck.u)).clamp(0.0, n - 1.0);
                        p.pos = v;
                        p.from = v;
                        p.target = v;
                        p.layout();
                    }
                }
            });
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let (x, y) = xy(lp);
            let _ = ReleaseCapture();
            with(|p| {
                let Some((_, _, moved)) = p.drag.take() else {
                    return;
                };
                if moved {
                    let r = p.pos.round();
                    p.turn_to(r);
                    return;
                }
                match p.hit(x, y) {
                    Some(i) if i == p.front => p.choose(i),
                    Some(i) => p.turn_to(i as f32),
                    None => p.set_peek(!p.peek),
                }
            });
            LRESULT(0)
        }
        WM_ACTIVATE => {
            if (wp.0 & 0xFFFF) as u32 == WA_INACTIVE {
                let choosing = with(|p| p.choosing.is_some()).unwrap_or(true);
                if !choosing {
                    close();
                }
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(h, m, wp, lp),
    }
}
