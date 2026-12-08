//! Whole-desktop colour themes: one palette restyles the bar, dock, notch,
//! menus and panels. Theme 0 is Azr's classic glass look.

use crate::iconplate::TINT_CUSTOM;
use crate::settings::{IconStyle, Look, Settings};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Theme {
    pub name: &'static str,
    /// Panel and box background.
    pub fill: [u8; 3],
    /// Borders, brackets and the dock icon tint.
    pub edge: [u8; 3],
    /// Main text.
    pub text: [u8; 3],
    /// Second colour: now playing, highlights.
    pub accent: [u8; 3],
}

const fn t(
    name: &'static str,
    fill: [u8; 3],
    edge: [u8; 3],
    text: [u8; 3],
    accent: [u8; 3],
) -> Theme {
    Theme {
        name,
        fill,
        edge,
        text,
        accent,
    }
}

/// Selectable themes; `ui_theme = i + 1` picks `THEMES[i]`.
pub const THEMES: [Theme; 7] = [
    t(
        "Retro Sunset",
        [40, 36, 32],
        [196, 164, 120],
        [221, 199, 161],
        [152, 178, 124],
    ),
    t(
        "Gruvbox",
        [40, 40, 40],
        [215, 153, 33],
        [235, 219, 178],
        [184, 187, 38],
    ),
    t(
        "Nord",
        [46, 52, 64],
        [136, 192, 208],
        [216, 222, 233],
        [163, 190, 140],
    ),
    t(
        "Catppuccin",
        [30, 30, 46],
        [203, 166, 247],
        [205, 214, 244],
        [166, 227, 161],
    ),
    t(
        "Tokyo Night",
        [26, 27, 38],
        [122, 162, 247],
        [192, 202, 245],
        [158, 206, 106],
    ),
    t(
        "Ros\u{e9} Pine",
        [25, 23, 36],
        [235, 188, 186],
        [224, 222, 244],
        [156, 207, 216],
    ),
    t(
        "Everforest",
        [45, 53, 59],
        [167, 192, 128],
        [211, 198, 170],
        [131, 192, 146],
    ),
];

pub const CLASSIC_NAME: &str = "Classic (Azr glass)";

/// `ui_theme` value for the palette taken from the chosen wallpaper.
pub const WALLPAPER: u8 = THEMES.len() as u8 + 1;
pub const WALLPAPER_NAME: &str = "From wallpaper";

fn from_palette(p: crate::wallpalette::Palette) -> Theme {
    t(WALLPAPER_NAME, p[0], p[1], p[2], p[3])
}

/// The theme in use, or `None` for the classic look.
pub fn active(s: &Settings) -> Option<Theme> {
    if s.ui_theme == WALLPAPER {
        return s.wall_palette.map(from_palette);
    }
    (s.ui_theme as usize)
        .checked_sub(1)
        .and_then(|i| THEMES.get(i))
        .copied()
}

/// Theme the desktop from a wallpaper's palette (re-applies even when the
/// wallpaper theme is already on, so a new wallpaper's colours take effect).
pub fn apply_wallpaper(s: &mut Settings, palette: crate::wallpalette::Palette) {
    s.wall_palette = Some(palette);
    if s.ui_theme == WALLPAPER {
        s.icon_tint_rgb = palette[1];
    } else {
        apply(s, WALLPAPER);
    }
}

/// The palette the bracket bar draws with: the active theme, or Retro Sunset
/// when only the bracket bar is on.
pub fn bar_palette(s: &Settings) -> Theme {
    active(s).unwrap_or(THEMES[0])
}

/// Solid, flat panel look for a theme: no blur, a crisp border, themed text.
pub fn look(s: &Settings) -> Option<Look> {
    let th = active(s)?;
    let [r, g, b] = th.fill;
    let [er, eg, eb] = th.edge;
    Some(Look {
        dark: true,
        blur_sigma: 6.0,
        saturation: 1.0,
        tint: [236, r, g, b],
        rim: [255, er, eg, eb],
        solid: [246, r, g, b],
        highlight: 0.0,
        fg: th.text,
        liquify: false,
    })
}

/// Settings a theme changes, kept so "Classic" can put them back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SavedLook {
    pub dock_round: u8,
    pub notch_round: u8,
    pub notch_island: bool,
    pub menubar_bracket: bool,
    pub icon_style: IconStyle,
    pub icon_tint: u8,
    pub icon_tint_rgb: [u8; 3],
}

impl SavedLook {
    pub fn of(s: &Settings) -> Self {
        SavedLook {
            dock_round: s.dock_round,
            notch_round: s.notch_round,
            notch_island: s.notch_island,
            menubar_bracket: s.menubar_bracket,
            icon_style: s.icon_style,
            icon_tint: s.icon_tint,
            icon_tint_rgb: s.icon_tint_rgb,
        }
    }

    pub fn restore(self, s: &mut Settings) {
        s.dock_round = self.dock_round;
        s.notch_round = self.notch_round;
        s.notch_island = self.notch_island;
        s.menubar_bracket = self.menubar_bracket;
        s.icon_style = self.icon_style;
        s.icon_tint = self.icon_tint;
        s.icon_tint_rgb = self.icon_tint_rgb;
    }

    pub fn encode(&self) -> String {
        format!(
            "{},{},{},{},{},{},{:02X}{:02X}{:02X}",
            self.dock_round,
            self.notch_round,
            self.notch_island,
            self.menubar_bracket,
            self.icon_style.key(),
            self.icon_tint,
            self.icon_tint_rgb[0],
            self.icon_tint_rgb[1],
            self.icon_tint_rgb[2]
        )
    }

    pub fn parse(v: &str) -> Option<Self> {
        let f: Vec<&str> = v.split(',').map(str::trim).collect();
        if f.len() != 7 || f[6].len() != 6 || !f[6].is_ascii() {
            return None;
        }
        let byte = |i: usize| u8::from_str_radix(&f[6][i..i + 2], 16).ok();
        Some(SavedLook {
            dock_round: f[0].parse().ok()?,
            notch_round: f[1].parse().ok()?,
            notch_island: f[2].parse().ok()?,
            menubar_bracket: f[3].parse().ok()?,
            icon_style: IconStyle::parse(f[4])?,
            icon_tint: f[5].parse().ok()?,
            icon_tint_rgb: [byte(0)?, byte(2)?, byte(4)?],
        })
    }
}

/// Switch to theme `index` (0 = classic). Classic puts everything a theme
/// changes back to Azr's own defaults: the normal menu bar, the attached
/// notch, round corners and untinted dock icons.
pub fn apply(s: &mut Settings, index: u8) {
    let index = index.min(WALLPAPER);
    let reclassic = index == 0 && SavedLook::of(s) != SavedLook::of(&Settings::default());
    if (index == s.ui_theme && !reclassic) || (index == WALLPAPER && s.wall_palette.is_none()) {
        return;
    }
    if index == 0 {
        SavedLook::of(&Settings::default()).restore(s);
        s.classic = None;
        s.ui_theme = 0;
        return;
    }
    if s.ui_theme == 0 {
        s.classic = Some(SavedLook::of(s));
    }
    s.ui_theme = index;
    let Some(th) = active(s) else { return };
    s.menubar_bracket = true;
    // Squarer corners, and the notch floats as a box under the bar.
    s.dock_round = 14;
    s.notch_round = 14;
    s.notch_island = true;
    // Dock icons take the theme's border colour.
    s.icon_style = IconStyle::Tinted;
    s.icon_tint = TINT_CUSTOM;
    s.icon_tint_rgb = th.edge;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classic_has_no_override_and_themes_are_flat_and_bordered() {
        let s = Settings::default();
        assert!(active(&s).is_none() && look(&s).is_none());
        let mut s = Settings::default();
        apply(&mut s, 2);
        let l = look(&s).expect("themed look");
        assert_eq!(&l.rim[1..], &THEMES[1].edge);
        assert!(l.rim[0] == 255 && l.highlight == 0.0 && !l.liquify);
        assert_eq!(l.fg, THEMES[1].text);
    }

    #[test]
    fn classic_puts_back_azrs_own_look() {
        let mut s = Settings::default();
        s.dock_round = 41;
        s.menubar_bracket = true;
        s.icon_tint = 3;
        apply(&mut s, 1);
        assert!(s.menubar_bracket && s.notch_island);
        assert_eq!(s.tint(), THEMES[0].edge);
        apply(&mut s, 4);
        assert_eq!(s.tint(), THEMES[3].edge);
        apply(&mut s, 0);
        assert_eq!(s.ui_theme, 0);
        assert_eq!(SavedLook::of(&s), SavedLook::of(&Settings::default()));
        assert!(!s.menubar_bracket && s.classic.is_none());
        // Picking Classic again while already classic still resets a leftover bracket bar.
        s.menubar_bracket = true;
        apply(&mut s, 0);
        assert!(!s.menubar_bracket);
    }

    #[test]
    fn saved_look_survives_a_save() {
        let mut s = Settings::default();
        apply(&mut s, 3);
        let back = Settings::parse(&s.serialize());
        assert_eq!(back.ui_theme, 3);
        assert_eq!(back.classic, s.classic);
        assert_eq!(SavedLook::parse("1,2,true,false,nonsense,0,000000"), None);
    }

    #[test]
    fn wallpaper_theme_uses_the_extracted_palette_and_survives_a_save() {
        let mut s = Settings::default();
        apply(&mut s, WALLPAPER);
        assert_eq!(s.ui_theme, 0, "no palette yet: nothing to switch to");
        let p = [
            [10, 12, 30],
            [200, 120, 40],
            [230, 220, 210],
            [60, 180, 170],
        ];
        apply_wallpaper(&mut s, p);
        assert_eq!(s.ui_theme, WALLPAPER);
        let th = active(&s).unwrap();
        assert_eq!(
            (th.fill, th.edge, th.text, th.accent),
            (p[0], p[1], p[2], p[3])
        );
        assert_eq!(s.tint(), p[1]);
        let q = [[1, 2, 3], [4, 5, 6], [7, 8, 9], [10, 11, 12]];
        apply_wallpaper(&mut s, q);
        assert_eq!(s.tint(), q[1]);
        let back = Settings::parse(&s.serialize());
        assert_eq!((back.ui_theme, back.wall_palette), (WALLPAPER, Some(q)));
    }
}
