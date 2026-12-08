use crate::icons::Bitmap;
use windows::core::HSTRING;
use windows::Win32::Foundation::{COLORREF, RECT, SIZE};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, CreateFontW, DeleteDC, DeleteObject, DrawTextW, GdiFlush,
    GetTextExtentPoint32W, SelectObject, SetBkMode, SetTextColor, ANTIALIASED_QUALITY, BITMAPINFO,
    BITMAPINFOHEADER, BI_RGB, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DIB_RGB_COLORS,
    DT_END_ELLIPSIS, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, FF_DONTCARE, HGDIOBJ,
    OUT_DEFAULT_PRECIS, TRANSPARENT, VARIABLE_PITCH,
};

pub const ICON_FACE: &str = "Segoe Fluent Icons";

fn text_font_availability() -> (bool, bool) {
    static AVAILABLE: std::sync::OnceLock<(bool, bool)> = std::sync::OnceLock::new();
    *AVAILABLE.get_or_init(|| (load_bundled_fonts(), font_exists("Segoe UI Variable Text")))
}

pub fn text_face() -> &'static str {
    static FACE: std::sync::OnceLock<&'static str> = std::sync::OnceLock::new();
    FACE.get_or_init(|| {
        let (inter, segoe_variable) = text_font_availability();
        choose_text_face(inter, segoe_variable, supports_ui_text)
    })
}

fn supports_ui_text(face: &str) -> bool {
    supports_glyphs(face, "Azr 019 Àăâđêôơưạảãấầẫễệổỗớờợựỵ")
}

fn supports_glyphs(face: &str, text: &str) -> bool {
    use windows::Win32::Graphics::Gdi::{GetGlyphIndicesW, GGI_MARK_NONEXISTING_GLYPHS};
    let sample: Vec<u16> = text.encode_utf16().collect();
    if sample.is_empty() {
        return true;
    }
    let mut glyphs = vec![0; sample.len()];
    unsafe {
        let dc = CreateCompatibleDC(None);
        let f = font(
            &Style {
                px: 16,
                weight: 400,
            },
            face,
        );
        let previous = SelectObject(dc, HGDIOBJ(f.0));
        let count = GetGlyphIndicesW(
            dc,
            windows::core::PCWSTR(sample.as_ptr()),
            sample.len() as i32,
            glyphs.as_mut_ptr(),
            GGI_MARK_NONEXISTING_GLYPHS,
        );
        SelectObject(dc, previous);
        let _ = DeleteObject(HGDIOBJ(f.0));
        let _ = DeleteDC(dc);
        count as usize == sample.len()
            && glyphs
                .into_iter()
                .all(|glyph| glyph != 0 && glyph != 0xffff)
    }
}

pub fn pick_face(bundled_inter: bool, segoe_variable: bool) -> &'static str {
    if bundled_inter {
        "Inter"
    } else if segoe_variable {
        "Segoe UI Variable Text"
    } else {
        "Segoe UI"
    }
}

fn choose_text_face(
    bundled_inter: bool,
    segoe_variable: bool,
    mut supports: impl FnMut(&str) -> bool,
) -> &'static str {
    let mut candidates = Vec::with_capacity(4);
    if bundled_inter {
        candidates.push("Inter");
    }
    if segoe_variable {
        candidates.push("Segoe UI Variable Text");
    }
    candidates.extend(["Segoe UI", "Arial"]);
    candidates
        .into_iter()
        .find(|face| supports(face))
        .unwrap_or("Segoe UI")
}

fn choose_icon_face(
    fluent_icons: bool,
    mdl2_assets: bool,
    ui_symbol: bool,
    mut supports: impl FnMut(&str) -> bool,
) -> Option<&'static str> {
    let mut candidates = Vec::with_capacity(3);
    if fluent_icons {
        candidates.push("Segoe Fluent Icons");
    }
    if mdl2_assets {
        candidates.push("Segoe MDL2 Assets");
    }
    if ui_symbol {
        candidates.push("Segoe UI Symbol");
    }
    candidates.into_iter().find(|face| supports(face))
}

static MONO: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Draw all UI text in the monospace face (themes turn this on).
pub fn set_mono(on: bool) {
    MONO.store(on, std::sync::atomic::Ordering::Relaxed);
}

fn text_face_for(text: &str) -> &'static str {
    if MONO.load(std::sync::atomic::Ordering::Relaxed) {
        mono_face_for(text)
    } else {
        ui_face_for(text)
    }
}

fn ui_face_for(text: &str) -> &'static str {
    static CACHE: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<String, &'static str>>,
    > = std::sync::OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    if let Some(face) = cache
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(text)
        .copied()
    {
        return face;
    }
    let preferred = text_face();
    let face = if supports_glyphs(preferred, text) {
        preferred
    } else {
        let (inter, segoe_variable) = text_font_availability();
        choose_text_face(inter, segoe_variable, |face| supports_glyphs(face, text))
    };
    let mut cache = cache.lock().unwrap_or_else(|e| e.into_inner());
    if cache.len() >= 1024 {
        cache.clear();
    }
    cache.insert(text.to_owned(), face);
    face
}

pub fn render_icon(text: &str, style: &Style, w: i32, h: i32) -> Option<Bitmap> {
    static FACES: std::sync::OnceLock<(bool, bool, bool)> = std::sync::OnceLock::new();
    let (fluent_icons, mdl2_assets, ui_symbol) = *FACES.get_or_init(|| {
        (
            font_exists("Segoe Fluent Icons"),
            font_exists("Segoe MDL2 Assets"),
            font_exists("Segoe UI Symbol"),
        )
    });
    let face = choose_icon_face(fluent_icons, mdl2_assets, ui_symbol, |face| {
        supports_glyphs(face, text)
    })?;
    render_face(text, style, face, w, h)
}

fn load_bundled_fonts() -> bool {
    use windows::core::PCWSTR;
    use windows::Win32::Graphics::Gdi::{AddFontResourceExW, FONT_RESOURCE_CHARACTERISTICS};
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    let Some(dir) = exe.parent().map(|d| d.join("fonts")) else {
        return false;
    };
    let Ok(rd) = std::fs::read_dir(dir) else {
        return false;
    };
    let mut inter = false;
    for e in rd.flatten() {
        let p = e.path();
        let ok = p
            .extension()
            .and_then(|x| x.to_str())
            .map(|x| x.eq_ignore_ascii_case("ttf") || x.eq_ignore_ascii_case("otf"))
            .unwrap_or(false);
        if ok {
            let w: Vec<u16> = p
                .to_string_lossy()
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            let added = unsafe {
                AddFontResourceExW(
                    PCWSTR(w.as_ptr()),
                    FONT_RESOURCE_CHARACTERISTICS(0x10),
                    None,
                )
            };
            let name = p
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            if added > 0 && name.starts_with("inter-regular") {
                inter = true;
            }
        }
    }
    inter
}

fn font_exists(face: &str) -> bool {
    use windows::Win32::Foundation::LPARAM;
    use windows::Win32::Graphics::Gdi::{EnumFontFamiliesExW, LOGFONTW, TEXTMETRICW};
    unsafe extern "system" fn found(
        _: *const LOGFONTW,
        _: *const TEXTMETRICW,
        _: u32,
        lp: LPARAM,
    ) -> i32 {
        *(lp.0 as *mut bool) = true;
        0
    }
    unsafe {
        let dc = CreateCompatibleDC(None);
        let mut lf = LOGFONTW {
            lfCharSet: DEFAULT_CHARSET,
            ..Default::default()
        };
        for (i, c) in face.encode_utf16().take(31).enumerate() {
            lf.lfFaceName[i] = c;
        }
        let mut hit = false;
        EnumFontFamiliesExW(
            dc,
            &lf,
            Some(found),
            LPARAM(&mut hit as *mut bool as isize),
            0,
        );
        let _ = DeleteDC(dc);
        hit
    }
}

pub struct Style {
    pub px: i32,
    pub weight: i32,
}

fn font(style: &Style, face: &str) -> windows::Win32::Graphics::Gdi::HFONT {
    unsafe {
        CreateFontW(
            -style.px,
            0,
            0,
            0,
            style.weight,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            ANTIALIASED_QUALITY,
            (VARIABLE_PITCH.0 | FF_DONTCARE.0) as u32,
            &HSTRING::from(face),
        )
    }
}

/// The first installed monospace face, Nerd Fonts first, for the bracket menu bar.
pub fn mono_face() -> &'static str {
    static FACE: std::sync::OnceLock<&'static str> = std::sync::OnceLock::new();
    FACE.get_or_init(|| {
        [
            "Iosevka NF",
            "Iosevka Nerd Font",
            "IosevkaTerm NF",
            "IosevkaTerm Nerd Font",
            "Iosevka",
            "JetBrainsMono NF",
            "JetBrainsMono Nerd Font",
            "CaskaydiaCove NF",
            "CaskaydiaCove Nerd Font",
            "Cascadia Mono",
            "Consolas",
        ]
        .into_iter()
        .find(|face| font_exists(face))
        .unwrap_or("Consolas")
    })
}

/// `mono_face()` when it has every glyph of `text`, otherwise the UI face that does.
pub fn mono_face_for(text: &str) -> &'static str {
    static CACHE: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<String, &'static str>>,
    > = std::sync::OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    if let Some(face) = cache
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(text)
        .copied()
    {
        return face;
    }
    let mono = mono_face();
    let face = if supports_glyphs(mono, text) {
        mono
    } else {
        ui_face_for(text)
    };
    let mut cache = cache.lock().unwrap_or_else(|e| e.into_inner());
    if cache.len() >= 512 {
        cache.clear();
    }
    cache.insert(text.to_owned(), face);
    face
}

pub fn measure(text: &str, style: &Style) -> (i32, i32) {
    measure_face(text, style, text_face_for(text))
}

pub fn measure_face(text: &str, style: &Style, face: &str) -> (i32, i32) {
    unsafe {
        let dc = CreateCompatibleDC(None);
        let big = Style {
            px: style.px * SS,
            weight: style.weight,
        };
        let f = font(&big, face);
        let old = SelectObject(dc, HGDIOBJ(f.0));
        let wide: Vec<u16> = text.encode_utf16().collect();
        let mut sz = SIZE::default();
        let _ = GetTextExtentPoint32W(dc, &wide, &mut sz);
        SelectObject(dc, old);
        let _ = DeleteObject(HGDIOBJ(f.0));
        let _ = DeleteDC(dc);
        ((sz.cx + SS - 1) / SS, (sz.cy + SS - 1) / SS)
    }
}

pub fn render(text: &str, style: &Style, w: i32, h: i32) -> Option<Bitmap> {
    render_face(text, style, text_face_for(text), w, h)
}

pub fn render_face(text: &str, style: &Style, face: &str, w: i32, h: i32) -> Option<Bitmap> {
    if w <= 0 || h <= 0 || text.is_empty() {
        return None;
    }
    let big = render_raw(
        text,
        &Style {
            px: style.px * SS,
            weight: style.weight,
        },
        face,
        w * SS,
        h * SS,
    )?;
    let (w, h, s) = (w as usize, h as usize, SS as usize);
    let mut out = vec![0u8; w * h * 4];
    for y in 0..h {
        for x in 0..w {
            let mut sum = 0u32;
            for dy in 0..s {
                let row = ((y * s + dy) * w * s + x * s) * 4;
                for dx in 0..s {
                    sum += big.bgra[row + dx * 4 + 3] as u32;
                }
            }
            let a = (sum / (s * s) as u32) as u8;
            out[(y * w + x) * 4..(y * w + x) * 4 + 4].copy_from_slice(&[a, a, a, a]);
        }
    }
    Some(Bitmap {
        w: w as u32,
        h: h as u32,
        bgra: out,
    })
}

const SS: i32 = 3;

fn render_raw(text: &str, style: &Style, face: &str, w: i32, h: i32) -> Option<Bitmap> {
    if w <= 0 || h <= 0 || text.is_empty() {
        return None;
    }
    unsafe {
        let dc = CreateCompatibleDC(None);
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
        let Ok(dib) = CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0) else {
            let _ = DeleteDC(dc);
            return None;
        };
        if bits.is_null() {
            let _ = DeleteObject(HGDIOBJ(dib.0));
            let _ = DeleteDC(dc);
            return None;
        }
        std::ptr::write_bytes(bits.cast::<u8>(), 0, w as usize * h as usize * 4);
        let old_bmp = SelectObject(dc, HGDIOBJ(dib.0));
        let f = font(style, face);
        let old_font = SelectObject(dc, HGDIOBJ(f.0));
        SetBkMode(dc, TRANSPARENT);
        SetTextColor(dc, COLORREF(0x00FF_FFFF));
        let mut wide: Vec<u16> = text.encode_utf16().collect();
        let mut rc = RECT {
            left: 0,
            top: 0,
            right: w,
            bottom: h,
        };
        DrawTextW(
            dc,
            &mut wide,
            &mut rc,
            DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX,
        );

        let _ = GdiFlush();
        let src = std::slice::from_raw_parts(bits as *const u8, (w * h * 4) as usize);
        let mut out = vec![0u8; src.len()];
        for (s, d) in src.chunks_exact(4).zip(out.chunks_exact_mut(4)) {
            let a = s[0].max(s[1]).max(s[2]);
            d.copy_from_slice(&[a, a, a, a]);
        }
        SelectObject(dc, old_font);
        SelectObject(dc, old_bmp);
        let _ = DeleteObject(HGDIOBJ(f.0));
        let _ = DeleteObject(HGDIOBJ(dib.0));
        let _ = DeleteDC(dc);
        Some(Bitmap {
            w: w as u32,
            h: h as u32,
            bgra: out,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{choose_icon_face, choose_text_face, pick_face, supports_ui_text, text_face};

    #[test]
    fn text_font_falls_back_when_preferred_face_lacks_the_actual_glyphs() {
        let face = choose_text_face(true, true, |candidate| candidate != "Inter");
        assert_eq!(face, "Segoe UI Variable Text");
    }

    #[test]
    fn icon_font_falls_back_to_legacy_windows_icon_font() {
        assert_eq!(
            choose_icon_face(false, true, false, |_| true),
            Some("Segoe MDL2 Assets")
        );
        assert_eq!(
            choose_icon_face(false, false, true, |_| true),
            Some("Segoe UI Symbol")
        );
        assert_eq!(
            choose_icon_face(true, true, false, |candidate| candidate
                == "Segoe MDL2 Assets"),
            Some("Segoe MDL2 Assets")
        );
    }

    #[test]
    fn unsupported_icon_glyph_is_not_rendered_with_an_unrelated_font() {
        assert_eq!(choose_icon_face(true, true, true, |_| false), None);
    }

    #[test]
    fn selected_ui_font_can_draw_english_and_vietnamese() {
        assert!(supports_ui_text("Segoe UI"));
        assert!(supports_ui_text(text_face()));
    }

    #[test]
    fn renderer_produces_visible_english_and_vietnamese_glyphs() {
        let text = "Azr Display ắ ệ — 0123";
        let bmp = super::render(
            text,
            &super::Style {
                px: 18,
                weight: 400,
            },
            320,
            32,
        )
        .expect("Unicode text should render");
        assert_eq!(bmp.bgra.len(), (bmp.w * bmp.h * 4) as usize);
        assert!(bmp.bgra.chunks_exact(4).any(|pixel| pixel[3] > 0));
        assert!(super::supports_glyphs(super::text_face_for(text), text));
    }

    #[test]
    fn common_system_icon_glyphs_render_with_the_available_icon_font() {
        for glyph in ["\u{E713}", "\u{E721}"] {
            let bmp = super::render_icon(
                glyph,
                &super::Style {
                    px: 20,
                    weight: 400,
                },
                36,
                36,
            )
            .unwrap_or_else(|| panic!("system icon glyph {glyph:?} has no supported font"));
            assert!(bmp.bgra.chunks_exact(4).any(|pixel| pixel[3] > 0));
        }
    }

    #[test]
    fn never_picks_fonts_installed_by_the_user() {
        assert_eq!(pick_face(true, true), "Inter");
        assert_eq!(pick_face(false, true), "Segoe UI Variable Text");
        assert_eq!(pick_face(false, false), "Segoe UI");
        for f in [
            pick_face(true, false),
            pick_face(false, true),
            pick_face(false, false),
        ] {
            assert!(!f.contains("SF Pro"));
        }
    }
}
