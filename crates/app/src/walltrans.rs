//! Wallpaper transition: the new wallpaper grows out of a random spot as a
//! soft-edged circle, drawn just above the desktop and behind every window,
//! while the theme blends towards the new palette. The Windows wallpaper
//! itself is switched once the circle covers the screen, then the overlay fades.

use crate::popup::Popup;
use crate::prefs;
use azr_core::wallpalette::Palette;
use azr_platform::icons::Bitmap;
use azr_platform::{log, wallpaper, wic};
use azr_ui::gfx::Gfx;
use azr_ui::glass::GlassParams;
use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver};
use std::time::{Duration, Instant};
use windows::core::w;
use windows::Foundation::TimeSpan;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::UI::Color;
use windows::UI::Composition::{
    CompositionMappingMode, CompositionObject, CompositionPropertySet,
    CompositionRadialGradientBrush, CompositionStretch, Compositor, SpriteVisual,
};
use windows_core::{Interface, HSTRING};
use windows_numerics::Vector2;

const WM_READY: u32 = WM_APP + 170;
const WM_SET: u32 = WM_APP + 171;
/// Theme colour steps while the circle grows.
const T_THEME: usize = 1;
const T_START: usize = 2;
/// The circle has covered the screen.
const T_DONE: usize = 3;
/// The overlay has faded out.
const T_GONE: usize = 4;
const REVEAL_MS: f32 = 1500.0;
const FADE_MS: u32 = 320;
/// How many colour steps the theme takes on its way to the new palette.
const THEME_STEPS: u32 = 6;

struct Trans {
    popup: Popup,
    comp: Compositor,
    gfx: Gfx,
    path: PathBuf,
    palette: Option<Palette>,
    from: Option<Palette>,
    reach: f32,
    feather: f32,
    sprite: SpriteVisual,
    /// Holds `r`, the circle radius, which the compositor animates.
    props: CompositionPropertySet,
    mask: CompositionRadialGradientBrush,
    /// The Windows wallpaper has been switched.
    done: bool,
    rx: Receiver<Option<Bitmap>>,
    not_before: Instant,
    started: Option<Instant>,
    steps: u32,
    applied: bool,
}

thread_local! {
    static T: RefCell<Option<Trans>> = const { RefCell::new(None) };
}

fn with<R>(f: impl FnOnce(&mut Trans) -> R) -> Option<R> {
    T.with(|c| c.try_borrow_mut().ok()?.as_mut().map(f))
}

fn post(hwnd: isize, msg: u32) {
    unsafe {
        let _ = PostMessageW(Some(HWND(hwnd as *mut _)), msg, WPARAM(0), LPARAM(0));
    }
}

fn in_out(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    if t < 0.5 {
        4.0 * t * t * t
    } else {
        1.0 - (-2.0 * t + 2.0).powi(3) / 2.0
    }
}

fn lerp(a: Palette, b: Palette, t: f32) -> Palette {
    let mut out = a;
    for (o, (x, y)) in out.iter_mut().zip(a.iter().zip(b.iter())) {
        for k in 0..3 {
            o[k] = (x[k] as f32 + (y[k] as f32 - x[k] as f32) * t).round() as u8;
        }
    }
    out
}

/// A pseudo-random spot, kept away from the very edges.
fn random_spot(w: f32, h: f32) -> (f32, f32) {
    let n = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(12345);
    let mut x = n ^ 0x9E37_79B9_7F4A_7C15;
    x ^= x >> 33;
    x = x.wrapping_mul(0xFF51_AFD7_ED55_8CCD);
    x ^= x >> 33;
    let a = (x & 0xFFFF) as f32 / 65535.0;
    let b = ((x >> 16) & 0xFFFF) as f32 / 65535.0;
    (w * (0.1 + 0.8 * a), h * (0.1 + 0.8 * b))
}

/// Set `path` as the wallpaper with the reveal, theming the desktop from
/// `palette`. The reveal starts no sooner than `delay_ms` from now.
pub fn start(comp: &Compositor, path: PathBuf, palette: Option<Palette>, delay_ms: u64) {
    finish_now();
    match Trans::new(comp, path.clone(), palette, delay_ms) {
        Ok(t) => T.with(|c| *c.borrow_mut() = Some(t)),
        Err(e) => {
            log::line("walltrans", &format!("no transition: {e}"));
            set_plainly(path, palette);
        }
    }
}

/// Without the animation: set the wallpaper and theme straight away.
fn set_plainly(path: PathBuf, palette: Option<Palette>) {
    std::thread::spawn(move || {
        if !wallpaper::set(&path) {
            log::line("walltrans", "setting the wallpaper failed");
        }
    });
    if let Some(p) = palette {
        prefs::update(|s| azr_core::theme::apply_wallpaper(s, p));
    }
}

/// End a running transition at once (a new wallpaper was picked mid-way).
fn finish_now() {
    let Some(t) = T.with(|c| c.try_borrow_mut().ok().and_then(|mut b| b.take())) else {
        return;
    };
    let fading = t.done;
    let (path, palette, hwnd) = (t.path.clone(), t.palette, t.popup.hwnd);
    drop(t);
    unsafe {
        let _ = DestroyWindow(hwnd);
    }
    if !fading {
        set_plainly(path, palette);
    }
}

fn destroy() {
    let Some(t) = T.with(|c| c.try_borrow_mut().ok().and_then(|mut b| b.take())) else {
        return;
    };
    let hwnd = t.popup.hwnd;
    drop(t);
    unsafe {
        let _ = KillTimer(Some(hwnd), T_THEME);
        let _ = DestroyWindow(hwnd);
    }
}

impl Trans {
    fn new(
        comp: &Compositor,
        path: PathBuf,
        palette: Option<Palette>,
        delay_ms: u64,
    ) -> windows_core::Result<Trans> {
        let display = crate::display::selected();
        let (ox, oy) = display.origin();
        let (sw, sh) = display.size();
        let mut popup = Popup::new_with(
            comp,
            w!("AzrWallTrans"),
            Some(proc),
            WINDOW_EX_STYLE(0),
            GlassParams::dark((10.0, 10.0), 0.0),
            false,
        )?;
        popup.set_rect(ox, oy, sw, sh)?;
        popup.panel.set_rect(0.0, 0.0, 0.0, 0.0)?;
        let gfx = Gfx::shared(comp)?;
        let (w, h) = (sw as f32, sh as f32);
        let center = random_spot(w, h);
        // Distance to the farthest corner: the circle must cover all of it.
        let reach = [(0.0, 0.0), (w, 0.0), (0.0, h), (w, h)]
            .iter()
            .map(|(x, y)| ((x - center.0).powi(2) + (y - center.1).powi(2)).sqrt())
            .fold(0.0, f32::max);
        let feather = 0.16 * w.min(h);

        let mask = comp.CreateRadialGradientBrush()?;
        mask.SetMappingMode(CompositionMappingMode::Absolute)?;
        mask.SetEllipseCenter(Vector2 {
            X: center.0,
            Y: center.1,
        })?;
        mask.SetEllipseRadius(Vector2 { X: 0.5, Y: 0.5 })?;
        let solid = Color {
            A: 255,
            R: 255,
            G: 255,
            B: 255,
        };
        let clear = Color {
            A: 0,
            R: 255,
            G: 255,
            B: 255,
        };
        let stops = mask.ColorStops()?;
        stops.Append(&comp.CreateColorGradientStopWithOffsetAndColor(0.0, solid)?)?;
        let inner = comp.CreateColorGradientStopWithOffsetAndColor(0.0, solid)?;
        stops.Append(&inner)?;
        stops.Append(&comp.CreateColorGradientStopWithOffsetAndColor(1.0, clear)?)?;

        // The compositor animates `r`; the mask follows it every frame on its
        // own, so the reveal stays smooth whatever Azr's UI thread is doing.
        // The soft edge keeps a fixed width as the circle grows.
        let props = comp.CreatePropertySet()?;
        props.InsertScalar(&HSTRING::from("r"), 0.5)?;
        let p = props.cast::<CompositionObject>()?;
        let radius =
            comp.CreateExpressionAnimationWithExpression(&HSTRING::from("Vector2(p.r, p.r)"))?;
        radius.SetReferenceParameter(&HSTRING::from("p"), &p)?;
        mask.StartAnimation(&HSTRING::from("EllipseRadius"), &radius)?;
        let edge = comp.CreateExpressionAnimationWithExpression(&HSTRING::from(format!(
            "Clamp((p.r - {feather:.1}) / Max(p.r, 1.0), 0.0, 1.0)"
        )))?;
        edge.SetReferenceParameter(&HSTRING::from("p"), &p)?;
        inner.StartAnimation(&HSTRING::from("Offset"), &edge)?;

        let sprite = comp.CreateSpriteVisual()?;
        sprite.SetSize(Vector2 { X: w, Y: h })?;
        popup.content.Children()?.InsertAtTop(&sprite)?;

        // Decode the new wallpaper at screen size on a worker thread.
        let (tx, rx) = channel();
        let hwnd = popup.hwnd.0 as isize;
        let file = path.to_string_lossy().to_string();
        let px = sw.max(sh) as u32;
        std::thread::spawn(move || unsafe {
            use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let b = wic::decode_file_fit(&file, px);
            if tx.send(b).is_ok() {
                post(hwnd, WM_READY);
            }
        });

        let from =
            azr_core::theme::active(&prefs::get()).map(|t| [t.fill, t.edge, t.text, t.accent]);
        Ok(Trans {
            popup,
            comp: comp.clone(),
            gfx,
            path,
            palette,
            from,
            reach,
            feather,
            sprite,
            props,
            mask,
            done: false,
            rx,
            not_before: Instant::now() + Duration::from_millis(delay_ms),
            started: None,
            steps: 0,
            applied: false,
        })
    }

    /// The decoded wallpaper arrived: start now, or once the picker is gone.
    /// Returns false when decoding failed.
    fn ready(&mut self) -> bool {
        let Ok(Some(b)) = self.rx.try_recv() else {
            return false;
        };
        let Ok(surf) = self.gfx.surface_from_bgra(b.w, b.h, &b.bgra) else {
            return false;
        };
        let go = || -> windows_core::Result<()> {
            let img = self.comp.CreateSurfaceBrushWithSurface(&surf)?;
            img.SetStretch(CompositionStretch::UniformToFill)?;
            let masked = self.comp.CreateMaskBrush()?;
            masked.SetSource(&img)?;
            masked.SetMask(&self.mask)?;
            self.sprite.SetBrush(&masked)
        };
        if go().is_err() {
            return false;
        }
        let wait = self.not_before.saturating_duration_since(Instant::now());
        unsafe {
            SetTimer(
                Some(self.popup.hwnd),
                T_START,
                (wait.as_millis() as u32).max(1),
                None,
            );
        }
        true
    }

    fn begin(&mut self) {
        let hwnd = self.popup.hwnd;
        unsafe {
            // Sit just above the desktop, under every window.
            let _ = SetWindowPos(
                hwnd,
                Some(HWND_NOTOPMOST),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
            let above_desktop = FindWindowW(w!("Progman"), None)
                .ok()
                .and_then(|pm| GetWindow(pm, GW_HWNDPREV).ok())
                .filter(|a| *a != hwnd);
            let _ = SetWindowPos(
                hwnd,
                above_desktop.or(Some(HWND_BOTTOM)),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
        }
        let grow = || -> windows_core::Result<()> {
            let ease = self.comp.CreateCubicBezierEasingFunction(
                Vector2 { X: 0.55, Y: 0.0 },
                Vector2 { X: 0.25, Y: 1.0 },
            )?;
            let a = self.comp.CreateScalarKeyFrameAnimation()?;
            a.InsertKeyFrame(0.0, 0.5)?;
            a.InsertKeyFrameWithEasingFunction(1.0, self.reach + self.feather, &ease)?;
            a.SetDuration(TimeSpan {
                Duration: (REVEAL_MS * 10_000.0) as i64,
            })?;
            self.props.StartAnimation(&HSTRING::from("r"), &a)
        };
        if let Err(e) = grow() {
            log::line("walltrans", &format!("reveal animation failed: {e}"));
        }
        unsafe {
            SetTimer(Some(hwnd), T_THEME, 30, None);
            SetTimer(Some(hwnd), T_DONE, REVEAL_MS as u32, None);
        }
        self.started = Some(Instant::now());
    }

    /// Follow the reveal with the theme colours.
    fn theme_tick(&mut self) {
        let Some(s) = self.started else { return };
        let t = s.elapsed().as_secs_f32() * 1000.0 / REVEAL_MS;
        self.theme_step(in_out(t));
    }

    /// The circle covers the screen: switch the real wallpaper underneath.
    fn covered(&mut self) {
        unsafe {
            let _ = KillTimer(Some(self.popup.hwnd), T_THEME);
        }
        self.theme_step(1.0);
        let path = self.path.clone();
        let hwnd = self.popup.hwnd.0 as isize;
        std::thread::spawn(move || {
            if !wallpaper::set(&path) {
                log::line("walltrans", "setting the wallpaper failed");
            }
            post(hwnd, WM_SET);
        });
    }

    /// Blend the theme towards the new palette as the circle grows.
    fn theme_step(&mut self, e: f32) {
        let Some(to) = self.palette else { return };
        match self.from {
            Some(from) => {
                let want = ((e * THEME_STEPS as f32).floor() as u32).min(THEME_STEPS);
                if want > self.steps {
                    self.steps = want;
                    let p = lerp(from, to, want as f32 / THEME_STEPS as f32);
                    let last = want == THEME_STEPS;
                    prefs::update_with(last, |s| azr_core::theme::apply_wallpaper(s, p));
                    self.applied = last;
                }
            }
            // From the classic look there is nothing to blend: switch midway.
            None if e >= 0.5 && !self.applied => {
                self.applied = true;
                prefs::update(|s| azr_core::theme::apply_wallpaper(s, to));
            }
            None => {}
        }
    }

    fn wallpaper_set(&mut self) {
        if !self.applied {
            if let Some(p) = self.palette {
                prefs::update(|s| azr_core::theme::apply_wallpaper(s, p));
            }
            self.applied = true;
        }
        self.done = true;
        // The real wallpaper now matches the overlay underneath: fade it away.
        let _ = crate::motion::scalar(&self.comp, &self.sprite, "Opacity", 1.0, 0.0, FADE_MS);
        unsafe {
            SetTimer(Some(self.popup.hwnd), T_GONE, FADE_MS + 40, None);
        }
    }
}

unsafe extern "system" fn proc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match m {
        WM_READY => {
            if with(Trans::ready) == Some(false) {
                // Couldn't show the reveal: set everything directly.
                finish_now();
            }
            LRESULT(0)
        }
        WM_TIMER if wp.0 == T_START => {
            let _ = KillTimer(Some(h), T_START);
            with(Trans::begin);
            LRESULT(0)
        }
        WM_TIMER if wp.0 == T_THEME => {
            with(Trans::theme_tick);
            LRESULT(0)
        }
        WM_TIMER if wp.0 == T_DONE => {
            let _ = KillTimer(Some(h), T_DONE);
            with(Trans::covered);
            LRESULT(0)
        }
        WM_TIMER if wp.0 == T_GONE => {
            let _ = KillTimer(Some(h), T_GONE);
            destroy();
            LRESULT(0)
        }
        WM_SET => {
            with(Trans::wallpaper_set);
            LRESULT(0)
        }
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        _ => DefWindowProcW(h, m, wp, lp),
    }
}
