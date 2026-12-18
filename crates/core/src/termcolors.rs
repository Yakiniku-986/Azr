//! Terminal colours from Azr's theme, for terminals that follow it (Rio).
//!
//! A theme has four colours; a terminal needs sixteen plus a few extras.
//! The base colours come straight from the theme. Red, green, yellow and the
//! rest keep their usual hues, so program output still reads as expected,
//! with saturation taken from the theme's accent, a light tint towards it,
//! and enough contrast against the background to stay readable.

use crate::theme::Theme;

type Rgb = [u8; 3];

/// The `[colors]` keys a terminal config gets, in order.
pub const KEYS: [&str; 21] = [
    "background",
    "foreground",
    "cursor",
    "selection-background",
    "selection-foreground",
    "black",
    "red",
    "green",
    "yellow",
    "blue",
    "magenta",
    "cyan",
    "white",
    "light-black",
    "light-red",
    "light-green",
    "light-yellow",
    "light-blue",
    "light-magenta",
    "light-cyan",
    "light-white",
];

/// First line of the section Azr writes, so it can find it again.
pub const MARKER: &str = "# Colours set by Azr to match your theme; rewritten when it changes.";

/// One Half Dark, for the classic look.
const CLASSIC: [Rgb; 21] = [
    [0x28, 0x2C, 0x34],
    [0xDC, 0xDF, 0xE4],
    [0xDC, 0xDF, 0xE4],
    [0x47, 0x4E, 0x5D],
    [0xDC, 0xDF, 0xE4],
    [0x28, 0x2C, 0x34],
    [0xE0, 0x6C, 0x75],
    [0x98, 0xC3, 0x79],
    [0xE5, 0xC0, 0x7B],
    [0x61, 0xAF, 0xEF],
    [0xC6, 0x78, 0xDD],
    [0x56, 0xB6, 0xC2],
    [0xDC, 0xDF, 0xE4],
    [0x5A, 0x63, 0x74],
    [0xE0, 0x6C, 0x75],
    [0x98, 0xC3, 0x79],
    [0xE5, 0xC0, 0x7B],
    [0x61, 0xAF, 0xEF],
    [0xC6, 0x78, 0xDD],
    [0x56, 0xB6, 0xC2],
    [0xDC, 0xDF, 0xE4],
];

fn mix(a: Rgb, b: Rgb, t: f32) -> Rgb {
    let f = |x: u8, y: u8| {
        (x as f32 + (y as f32 - x as f32) * t)
            .round()
            .clamp(0.0, 255.0) as u8
    };
    [f(a[0], b[0]), f(a[1], b[1]), f(a[2], b[2])]
}

fn luminance(c: Rgb) -> f32 {
    let lin = |v: u8| {
        let v = v as f32 / 255.0;
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * lin(c[0]) + 0.7152 * lin(c[1]) + 0.0722 * lin(c[2])
}

/// WCAG contrast ratio, 1 to 21.
pub fn contrast(a: Rgb, b: Rgb) -> f32 {
    let (x, y) = (luminance(a), luminance(b));
    (x.max(y) + 0.05) / (x.min(y) + 0.05)
}

fn to_hsl(c: Rgb) -> (f32, f32, f32) {
    let [r, g, b] = c.map(|v| v as f32 / 255.0);
    let (max, min) = (r.max(g).max(b), r.min(g).min(b));
    let l = (max + min) / 2.0;
    let d = max - min;
    if d < 1e-6 {
        return (0.0, 0.0, l);
    }
    let s = d / (1.0 - (2.0 * l - 1.0).abs());
    let h = if max == r {
        60.0 * (((g - b) / d).rem_euclid(6.0))
    } else if max == g {
        60.0 * ((b - r) / d + 2.0)
    } else {
        60.0 * ((r - g) / d + 4.0)
    };
    (h, s, l)
}

fn from_hsl(h: f32, s: f32, l: f32) -> Rgb {
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let x = c * (1.0 - ((h / 60.0).rem_euclid(2.0) - 1.0).abs());
    let m = l - c / 2.0;
    let (r, g, b) = match (h.rem_euclid(360.0) / 60.0) as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    [r, g, b].map(|v| ((v + m) * 255.0).round().clamp(0.0, 255.0) as u8)
}

/// Move `c` lighter (on dark backgrounds) or darker until it reaches
/// `min` contrast against `bg`.
fn readable(c: Rgb, bg: Rgb, min: f32) -> Rgb {
    let towards = if luminance(bg) < 0.25 {
        [255, 255, 255]
    } else {
        [0, 0, 0]
    };
    let mut out = c;
    for step in 1..=20 {
        if contrast(out, bg) >= min {
            break;
        }
        out = mix(c, towards, step as f32 * 0.05);
    }
    out
}

/// Colours for each of [`KEYS`]: One Half Dark for the classic look
/// (`None`), otherwise built from the theme.
pub fn colors(theme: Option<Theme>) -> [Rgb; 21] {
    let Some(th) = theme else {
        return CLASSIC;
    };
    let bg = th.fill;
    let dark = luminance(bg) < 0.25;
    let fg = readable(th.text, bg, 7.0);
    let (_, accent_s, _) = to_hsl(th.accent);
    let sat = if accent_s < 0.1 {
        0.45
    } else {
        (accent_s * 0.9).clamp(0.4, 0.7)
    };
    let (normal_l, bright_l) = if dark { (0.64, 0.73) } else { (0.40, 0.32) };
    let hue = |h: f32, l: f32| {
        let base = mix(from_hsl(h, sat, l), th.accent, 0.18);
        readable(base, bg, 3.5)
    };
    // Red, green, yellow, blue, magenta, cyan.
    let hues = [355.0, 95.0, 42.0, 212.0, 295.0, 182.0];
    let normal = hues.map(|h| hue(h, normal_l));
    let bright = hues.map(|h| hue(h, bright_l));
    let mut out = [[0u8; 3]; 21];
    out[0] = bg;
    out[1] = fg;
    out[2] = readable(th.accent, bg, 3.0);
    out[3] = mix(bg, th.edge, 0.45);
    out[4] = fg;
    out[5] = mix(bg, fg, 0.12);
    out[6..12].copy_from_slice(&normal);
    out[12] = mix(fg, bg, 0.12);
    // Comments and shell suggestions: dim, but still readable.
    out[13] = readable(mix(bg, fg, 0.42), bg, 2.6);
    out[14..20].copy_from_slice(&bright);
    out[20] = fg;
    out
}

/// The `[colors]` section, starting with [`MARKER`].
pub fn section(theme: Option<Theme>) -> String {
    let mut s = format!("{MARKER}\n[colors]\n");
    for (k, c) in KEYS.iter().zip(colors(theme)) {
        s.push_str(&format!("{k} = '#{:02X}{:02X}{:02X}'\n", c[0], c[1], c[2]));
    }
    s
}

/// `config` with its `[colors]` section (and Azr's marker line above it)
/// replaced by `section`, or `section` added at the end. Everything else
/// stays as it was.
pub fn replace_colors(config: &str, section: &str) -> String {
    let lines: Vec<&str> = config.lines().collect();
    let header = |l: &str| l.trim_start().starts_with('[');
    let Some(start) = lines.iter().position(|l| l.trim() == "[colors]") else {
        let mut out = config.trim_end().to_string();
        if !out.is_empty() {
            out.push_str("\n\n");
        }
        out.push_str(section);
        return out;
    };
    let end = lines[start + 1..]
        .iter()
        .position(|l| header(l))
        .map_or(lines.len(), |i| start + 1 + i);
    let from = if start > 0 && lines[start - 1].trim() == MARKER {
        start - 1
    } else {
        start
    };
    let mut out = lines[..from].join("\n");
    if !out.is_empty() {
        out.push('\n');
    }
    out.push_str(section);
    if end < lines.len() {
        out.push('\n');
        out.push_str(&lines[end..].join("\n"));
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::THEMES;

    #[test]
    fn classic_is_one_half_dark() {
        let c = colors(None);
        assert_eq!(c[0], [0x28, 0x2C, 0x34]);
        assert_eq!(c[6], [0xE0, 0x6C, 0x75]);
    }

    #[test]
    fn themed_colours_stay_readable() {
        for th in THEMES {
            let c = colors(Some(th));
            let bg = c[0];
            assert_eq!(bg, th.fill, "{}", th.name);
            assert!(contrast(c[1], bg) >= 7.0, "{} text", th.name);
            for i in (6..12).chain(14..20) {
                assert!(contrast(c[i], bg) >= 3.5, "{} {}", th.name, KEYS[i]);
            }
            assert!(contrast(c[13], bg) >= 2.6, "{} light-black", th.name);
        }
    }

    #[test]
    fn colours_keep_their_hues() {
        let c = colors(Some(THEMES[0]));
        let (red_h, ..) = to_hsl(c[6]);
        let (green_h, ..) = to_hsl(c[7]);
        let (blue_h, ..) = to_hsl(c[9]);
        assert!(!(30.0..330.0).contains(&red_h), "red hue {red_h}");
        assert!((60.0..160.0).contains(&green_h), "green hue {green_h}");
        assert!((180.0..260.0).contains(&blue_h), "blue hue {blue_h}");
    }

    #[test]
    fn only_the_colours_section_changes() {
        let config = "padding = [10]\n\n[cursor]\nshape = 'block'\n\n# old note\n[colors]\nbackground = '#000000'\nred = '#FF0000'\n\n[window]\nopacity = 0.9\n";
        let out = replace_colors(config, &section(None));
        assert!(out.starts_with("padding = [10]\n\n[cursor]\nshape = 'block'\n\n# old note\n"));
        assert!(out.contains(MARKER));
        assert!(out.contains("background = '#282C34'"));
        assert!(!out.contains("'#FF0000'"));
        assert!(out.contains("[window]\nopacity = 0.9\n"));
        // Running it again changes nothing.
        assert_eq!(replace_colors(&out, &section(None)), out);
    }

    #[test]
    fn adds_a_section_when_there_is_none() {
        let out = replace_colors("[cursor]\nshape = 'block'\n", &section(None));
        assert!(out.starts_with("[cursor]\nshape = 'block'\n\n"));
        assert!(out.ends_with("light-white = '#DCDFE4'\n"));
    }
}
