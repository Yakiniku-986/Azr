//! Derive a theme palette from a wallpaper: a dark panel fill, a vivid border
//! colour, a second accent and light text, all tuned for contrast.

/// `[fill, edge, text, accent]`, in the order `theme::Theme` stores them.
pub type Palette = [[u8; 3]; 4];

fn hsl(c: [u8; 3]) -> (f32, f32, f32) {
    let [r, g, b] = c.map(|v| v as f32 / 255.0);
    let (max, min) = (r.max(g).max(b), r.min(g).min(b));
    let l = (max + min) / 2.0;
    if max - min < 1e-4 {
        return (0.0, 0.0, l);
    }
    let d = max - min;
    let s = if l > 0.5 {
        d / (2.0 - max - min)
    } else {
        d / (max + min)
    };
    let h = if max == r {
        ((g - b) / d).rem_euclid(6.0)
    } else if max == g {
        (b - r) / d + 2.0
    } else {
        (r - g) / d + 4.0
    };
    (h * 60.0, s, l)
}

fn rgb(h: f32, s: f32, l: f32) -> [u8; 3] {
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let hp = h.rem_euclid(360.0) / 60.0;
    let x = c * (1.0 - (hp % 2.0 - 1.0).abs());
    let (r, g, b) = match hp as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let m = l - c / 2.0;
    [r, g, b].map(|v| ((v + m).clamp(0.0, 1.0) * 255.0).round() as u8)
}

fn hue_gap(a: f32, b: f32) -> f32 {
    let d = (a - b).rem_euclid(360.0);
    d.min(360.0 - d)
}

/// Too close to grey to have a hue. HSL saturation cannot tell: it calls the
/// faint noise JPEGs leave in black or white fully saturated.
fn colourless(c: [u8; 3]) -> bool {
    c.iter().max().unwrap() - c.iter().min().unwrap() < 12
}

/// Build a palette from premultiplied (or opaque) BGRA pixels.
pub fn extract(bgra: &[u8]) -> Palette {
    // Bucket colours at 4 bits per channel and average each bucket.
    let mut buckets = vec![(0u32, 0u64, 0u64, 0u64); 4096];
    let px = bgra.len() / 4;
    let step = (px / 40_000).max(1);
    let mut total = 0u32;
    for i in (0..px).step_by(step) {
        let p = &bgra[i * 4..i * 4 + 4];
        if p[3] < 128 {
            continue;
        }
        let (b, g, r) = (p[0], p[1], p[2]);
        let k = ((r >> 4) as usize) << 8 | ((g >> 4) as usize) << 4 | (b >> 4) as usize;
        let e = &mut buckets[k];
        e.0 += 1;
        e.1 += r as u64;
        e.2 += g as u64;
        e.3 += b as u64;
        total += 1;
    }
    let mut clusters: Vec<(u32, [u8; 3])> = buckets
        .iter()
        .filter(|e| e.0 > 0)
        .map(|e| {
            let n = e.0 as u64;
            (e.0, [(e.1 / n) as u8, (e.2 / n) as u8, (e.3 / n) as u8])
        })
        .collect();
    clusters.sort_by(|a, b| b.0.cmp(&a.0));
    if clusters.is_empty() {
        clusters.push((1, [60, 60, 70]));
        total = 1;
    }
    let floor = (total as f32 * 0.002).max(1.0) as u32;
    let vivid = |c: &(u32, [u8; 3])| {
        let (_, s, l) = hsl(c.1);
        s * (1.0 - (l - 0.55).abs() * 1.4).max(0.0) * (c.0 as f32).sqrt()
    };
    let best = |skip_hue: Option<f32>| {
        clusters
            .iter()
            .filter(|c| c.0 >= floor && !colourless(c.1))
            .filter(|c| skip_hue.is_none_or(|h| hue_gap(hsl(c.1).0, h) >= 50.0))
            .filter(|c| hsl(c.1).1 >= 0.15)
            .max_by(|a, b| vivid(a).total_cmp(&vivid(b)))
            .map(|c| hsl(c.1))
    };

    let main = best(None);
    if main.is_none() && colourless(clusters[0].1) {
        // Nothing to take a hue from: grey panels and borders, white accent.
        return [[28; 3], [173; 3], [224; 3], [242; 3]];
    }
    let dom = hsl(clusters[0].1);
    let (eh, es, _) = main.unwrap_or((dom.0, 0.25, 0.5));
    let (ah, as_, _) = best(Some(eh)).unwrap_or(((eh + 140.0) % 360.0, es, 0.5));
    let fill_hue = if dom.1 < 0.06 { eh } else { dom.0 };
    let fill_sat = if dom.1 < 0.06 {
        0.12
    } else {
        (dom.1 * 0.8).min(0.3)
    };
    [
        rgb(fill_hue, fill_sat, 0.11),
        rgb(eh, es.clamp(0.45, 0.85), 0.68),
        rgb(eh, 0.3, 0.88),
        rgb(ah, as_.clamp(0.4, 0.8), 0.66),
    ]
}

/// Relative luminance, 0..1 (sRGB, approximate).
pub fn luminance(c: [u8; 3]) -> f32 {
    let [r, g, b] = c.map(|v| (v as f32 / 255.0).powf(2.2));
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image(colors: &[[u8; 3]]) -> Vec<u8> {
        let mut v = Vec::new();
        for c in colors {
            for _ in 0..2000 {
                v.extend_from_slice(&[c[2], c[1], c[0], 255]);
            }
        }
        v
    }

    fn contrast(a: [u8; 3], b: [u8; 3]) -> f32 {
        let (x, y) = (luminance(a), luminance(b));
        (x.max(y) + 0.05) / (x.min(y) + 0.05)
    }

    #[test]
    fn palette_follows_the_wallpaper_hues() {
        // Mostly dark blue with orange highlights and some teal.
        let p = extract(&image(&[
            [20, 30, 70],
            [20, 30, 70],
            [20, 30, 70],
            [240, 140, 30],
            [30, 170, 160],
        ]));
        let [fill, edge, text, accent] = p;
        assert!(
            hue_gap(hsl(fill).0, 228.0) < 20.0,
            "fill keeps the blue: {fill:?}"
        );
        let (eh, ah) = (hsl(edge).0, hsl(accent).0);
        assert!(
            hue_gap(eh, 32.0) < 20.0 || hue_gap(eh, 176.0) < 20.0,
            "edge {edge:?}"
        );
        assert!(hue_gap(eh, ah) >= 50.0, "accent differs: {accent:?}");
        for c in [edge, text, accent] {
            assert!(contrast(c, fill) >= 4.5, "{c:?} on {fill:?}");
        }
    }

    #[test]
    fn grey_and_empty_images_still_give_a_readable_palette() {
        for px in [image(&[[128, 128, 128], [30, 30, 30]]), Vec::new()] {
            let [fill, edge, text, accent] = extract(&px);
            for c in [edge, text, accent] {
                assert!(contrast(c, fill) >= 4.5, "{c:?} on {fill:?}");
            }
        }
    }

    #[test]
    fn colourless_wallpapers_get_grey_and_white() {
        // The last two carry the faint colour noise JPEGs leave in black and white.
        for px in [
            image(&[[0, 0, 0], [255, 255, 255]]),
            image(&[[128, 128, 128], [30, 30, 30]]),
            image(&[[2, 0, 0], [0, 3, 1], [255, 250, 252]]),
        ] {
            for c in extract(&px) {
                assert!(c[0] == c[1] && c[1] == c[2], "{c:?} is not grey");
            }
        }
        // A little real colour still wins over a black background.
        let [_, edge, ..] = extract(&image(&[[0, 0, 0], [0, 0, 0], [0, 0, 0], [230, 60, 40]]));
        assert!(hsl(edge).1 > 0.4, "{edge:?}");
    }

    #[test]
    fn hsl_round_trips() {
        for c in [[255, 0, 0], [12, 200, 99], [40, 36, 32], [255, 255, 255]] {
            let (h, s, l) = hsl(c);
            let back = rgb(h, s, l);
            for i in 0..3 {
                assert!(
                    (back[i] as i32 - c[i] as i32).abs() <= 1,
                    "{c:?} -> {back:?}"
                );
            }
        }
    }
}
