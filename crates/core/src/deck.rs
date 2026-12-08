//! Geometry for the wallpaper picker's card deck: cards held fanned out like a
//! hand along the bottom of the screen, turning around a pivot far below it.

/// Cards shown on each side of the front card.
pub const SIDE: f32 = 7.0;
/// Extra size of the front card.
pub const FRONT_SCALE: f32 = 0.22;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Deck {
    pub w: f32,
    pub h: f32,
    /// Scale unit: 1.0 on a 1920×1200 screen.
    pub u: f32,
    pub card_w: f32,
    pub card_h: f32,
    pivot: (f32, f32),
    radius: f32,
}

/// Where one card sits: centre, rotation (degrees, clockwise), scale and opacity.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Slot {
    pub cx: f32,
    pub cy: f32,
    pub angle: f32,
    pub scale: f32,
    pub opacity: f32,
}

impl Deck {
    pub fn new(w: f32, h: f32) -> Deck {
        let u = (w / 1920.0).min(h / 1200.0).max(0.6);
        let (card_w, card_h) = (212.0 * u, 300.0 * u);
        let pivot = (w / 2.0, h + 1650.0 * u);
        let front_cy = h - card_h * 0.5 - 96.0 * u;
        Deck {
            w,
            h,
            u,
            card_w,
            card_h,
            pivot,
            radius: pivot.1 - front_cy,
        }
    }

    /// The card `k` places from the front (fractional while the deck turns).
    pub fn slot(&self, k: f32) -> Slot {
        let near = (1.0 - k.abs()).max(0.0);
        let step1 = 204.0 * self.u / self.radius;
        let step_n = 132.0 * self.u / self.radius;
        let a = k.signum() * (step1 * k.abs().min(1.0) + step_n * (k.abs() - 1.0).max(0.0));
        let lift = 66.0 * self.u * near;
        Slot {
            cx: self.pivot.0 + self.radius * a.sin(),
            cy: self.pivot.1 - self.radius * a.cos() - lift,
            angle: a.to_degrees(),
            scale: 1.0 + FRONT_SCALE * near,
            opacity: (SIDE + 1.0 - k.abs()).clamp(0.0, 1.0),
        }
    }

    /// Whether screen point `(x, y)` falls on the card at slot `s`.
    pub fn hits(&self, s: &Slot, x: f32, y: f32) -> bool {
        let (dx, dy) = (x - s.cx, y - s.cy);
        let a = -s.angle.to_radians();
        let lx = dx * a.cos() - dy * a.sin();
        let ly = dx * a.sin() + dy * a.cos();
        lx.abs() <= self.card_w * s.scale / 2.0 && ly.abs() <= self.card_h * s.scale / 2.0
    }
}

/// Ease-out cubic, `t` in 0..1.
pub fn out_cubic(t: f32) -> f32 {
    1.0 - (1.0 - t.clamp(0.0, 1.0)).powi(3)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn front_card_is_centred_raised_and_largest() {
        let d = Deck::new(1920.0, 1080.0);
        let f = d.slot(0.0);
        assert!((f.cx - 960.0).abs() < 0.5 && f.angle == 0.0);
        assert!((f.scale - 1.22).abs() < 1e-4);
        let (l, r) = (d.slot(-1.0), d.slot(1.0));
        assert!(l.cx < f.cx && r.cx > f.cx && l.angle < 0.0 && r.angle > 0.0);
        assert!(r.cy > f.cy && r.scale == 1.0);
        // The front card sits fully on screen.
        assert!(f.cy + d.card_h * f.scale / 2.0 < 1080.0);
    }

    #[test]
    fn neighbours_are_spaced_wider_than_the_rest_and_far_cards_fade() {
        let d = Deck::new(1920.0, 1080.0);
        let gap = |a: f32, b: f32| d.slot(b).cx - d.slot(a).cx;
        assert!(gap(0.0, 1.0) > gap(1.0, 2.0));
        assert_eq!(d.slot(7.0).opacity, 1.0);
        assert_eq!(d.slot(8.5).opacity, 0.0);
    }

    #[test]
    fn hit_test_follows_the_rotation() {
        let d = Deck::new(1920.0, 1080.0);
        let s = d.slot(3.0);
        assert!(d.hits(&s, s.cx, s.cy));
        assert!(!d.hits(&s, s.cx, s.cy - d.card_h));
        assert!(!d.hits(&d.slot(0.0), 50.0, 50.0));
    }
}
