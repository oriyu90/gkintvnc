//! Framebuffer view geometry: Fit / 1:1 / Stretch placement, screen ↔
//! framebuffer coordinate mapping and wheel→button translation.

use egui::{Pos2, Rect, Vec2};

use crate::profile::DisplayScale;

/// Placement of the framebuffer inside the available rect.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ViewTransform {
    /// Destination rect in egui screen coordinates.
    pub dest: Rect,
    /// fb size this transform was computed for.
    pub fb_size: Vec2,
    pub scale: DisplayScale,
}

impl ViewTransform {
    pub fn compute(avail: Rect, fb_w: f32, fb_h: f32, scale: DisplayScale) -> ViewTransform {
        let fb_size = Vec2::new(fb_w.max(1.0), fb_h.max(1.0));
        let dest = match scale {
            DisplayScale::Fit => {
                let s = (avail.width() / fb_size.x).min(avail.height() / fb_size.y);
                let size = fb_size * s.max(0.0);
                Rect::from_center_size(avail.center(), size)
            }
            DisplayScale::Stretch => avail,
            DisplayScale::OneToOne => Rect::from_min_size(avail.min, fb_size),
        };
        ViewTransform {
            dest,
            fb_size,
            scale,
        }
    }

    /// Screen point → framebuffer pixel coordinate (clamped to fb bounds).
    pub fn screen_to_fb(&self, pos: Pos2) -> Option<(u16, u16)> {
        if !self.dest.contains(pos) {
            return None;
        }
        let rel = pos - self.dest.min;
        let fx = (rel.x / self.dest.width()) * self.fb_size.x;
        let fy = (rel.y / self.dest.height()) * self.fb_size.y;
        let x = (fx.trunc() as i32).clamp(0, self.fb_size.x as i32 - 1);
        let y = (fy.trunc() as i32).clamp(0, self.fb_size.y as i32 - 1);
        Some((x as u16, y as u16))
    }

    /// True when the pointer is over the framebuffer area.
    pub fn contains(&self, pos: Pos2) -> bool {
        self.dest.contains(pos)
    }
}

/// Wheel delta accumulation → VNC pointer buttons 4 (up) / 5 (down) and 6/7
/// (left/right). Each notch is one press+release pair, repeated
/// `multiplier` times (per-profile scroll amount: macOS treats a single
/// wheel press as a very small scroll, so ×1 often feels like "barely
/// scrolls"; ×3–×5 is the usual fix).
///
/// Sub-notch remainders are carried across `feed` calls: trackpads and
/// high-resolution wheels deliver many small deltas, and discarding the
/// remainder of each event made scrolling appear dead on such devices.
pub struct WheelState {
    pub pending: Vec<u8>,
    /// Wheel presses emitted per notch (≥1; from the profile).
    pub multiplier: u32,
    acc_x: f32,
    acc_y: f32,
}

impl Default for WheelState {
    fn default() -> WheelState {
        WheelState {
            pending: Vec::new(),
            multiplier: 1,
            acc_x: 0.0,
            acc_y: 0.0,
        }
    }
}

/// Hard cap on queued wheel presses: a fling gesture must not flood the
/// net channel with thousands of stalenotches (display lag). Excess
/// notches are dropped (accumulator still consumed). Sized so a single
/// notch at the maximum ×50 multiplier (50 presses) plus a fast second
/// notch still fits without truncation.
const MAX_PENDING_WHEEL: usize = 250;

impl WheelState {
    fn push_n(&mut self, button: u8, n: u32) {
        for _ in 0..n {
            if self.pending.len() >= MAX_PENDING_WHEEL {
                return;
            }
            self.pending.push(button);
        }
    }

    /// egui raw_scroll_delta: positive y = wheel up. One "notch" ≈ 50px.
    pub fn feed(&mut self, dx: f32, dy: f32) {
        const NOTCH: f32 = 50.0;
        let mult = self.multiplier.max(1);
        self.acc_y += dy;
        self.acc_x += dx;
        while self.acc_y >= NOTCH {
            self.push_n(4, mult); // up
            self.acc_y -= NOTCH;
        }
        while self.acc_y <= -NOTCH {
            self.push_n(5, mult); // down
            self.acc_y += NOTCH;
        }
        while self.acc_x >= NOTCH {
            self.push_n(7, mult); // right
            self.acc_x -= NOTCH;
        }
        while self.acc_x <= -NOTCH {
            self.push_n(6, mult); // left
            self.acc_x += NOTCH;
        }
    }

    /// Drop pending wheel buttons and sub-notch remainders.
    pub fn clear(&mut self) {
        self.pending.clear();
        self.acc_x = 0.0;
        self.acc_y = 0.0;
    }

    /// VNC button bits for a wheel event: press then release.
    /// Buttons 4..=7 are momentary, so the released mask has no wheel bits.
    pub fn button_bit(button: u8) -> u8 {
        match button {
            4 => 0b01000,
            5 => 0b10000,
            6 => 0b100000,
            7 => 0b1000000,
            _ => 0,
        }
    }
}

/// Display texture tile size (fb pixels): the framebuffer is split
/// into a grid of these; only tiles intersecting a dirty rect are
/// re-uploaded, so a cursor move / clock tick costs one 256×256
/// upload instead of the whole 1920×1080 frame.
pub const TILE_SIZE: u32 = 256;

/// Tile rectangles `(x, y, w, h)` covering a `w`×`h` framebuffer in
/// row-major order. Edge tiles are clipped to the frame.
pub fn tile_rects(w: u32, h: u32) -> Vec<(u32, u32, u32, u32)> {
    let mut out = Vec::new();
    let mut y = 0;
    while y < h {
        let th = TILE_SIZE.min(h - y);
        let mut x = 0;
        while x < w {
            let tw = TILE_SIZE.min(w - x);
            out.push((x, y, tw, th));
            x += tw.max(1);
        }
        y += th.max(1);
    }
    out
}

/// True when `(x,y,w,h)` intersects any rect in `rects`.
pub fn rects_intersect(x: u32, y: u32, w: u32, h: u32, rects: &[(u32, u32, u32, u32)]) -> bool {
    rects.iter().any(|&(rx, ry, rw, rh)| {
        x < rx.saturating_add(rw)
            && rx < x.saturating_add(w)
            && y < ry.saturating_add(rh)
            && ry < y.saturating_add(h)
    })
}

/// Gather one tile's pixels (RGBA8888, tightly packed tile rows) from
/// the full framebuffer stride. Out-of-range parts are zero-filled.
pub fn gather_tile(src: &[u8], fb_w: u32, tile: (u32, u32, u32, u32)) -> Vec<u8> {
    let (x, y, tw, th) = tile;
    let stride = fb_w as usize * 4;
    let mut out = vec![0u8; tw as usize * th as usize * 4];
    if stride == 0 {
        return out;
    }
    for row in 0..th {
        let so = (y + row) as usize * stride + x as usize * 4;
        let eo = so + tw as usize * 4;
        if eo <= src.len() {
            out[row as usize * tw as usize * 4..(row as usize + 1) * tw as usize * 4]
                .copy_from_slice(&src[so..eo]);
        }
    }
    out
}

/// Sub-rect of `dest` (the whole framebuffer's screen rect) occupied
/// by one tile — proportional mapping, used for both Fit (uniform
/// scale) and Stretch; 1:1 is just dest == fb size in points.
pub fn tile_dest_rect(dest: Rect, fb_size: (u32, u32), tile: (u32, u32, u32, u32)) -> Rect {
    let (fw, fh) = (fb_size.0.max(1) as f32, fb_size.1.max(1) as f32);
    let (x, y, tw, th) = tile;
    Rect::from_min_max(
        Pos2::new(
            dest.min.x + dest.width() * (x as f32 / fw),
            dest.min.y + dest.height() * (y as f32 / fh),
        ),
        Pos2::new(
            dest.min.x + dest.width() * ((x + tw) as f32 / fw),
            dest.min.y + dest.height() * ((y + th) as f32 / fh),
        ),
    )
}

/// egui pointer button → VNC button bit (1=left, 2=middle, 4=right).
pub fn pointer_bit(button: egui::PointerButton) -> u8 {
    match button {
        egui::PointerButton::Primary => 1,
        egui::PointerButton::Secondary => 4,
        egui::PointerButton::Middle => 2,
        egui::PointerButton::Extra1 => 8,
        egui::PointerButton::Extra2 => 16,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn avail() -> Rect {
        Rect::from_min_size(Pos2::new(0.0, 0.0), Vec2::new(800.0, 600.0))
    }

    #[test]
    fn fit_letterboxes() {
        // 1600x1200 fb into 800x600 → scale 0.5 → dest 800x600 centered.
        let t = ViewTransform::compute(avail(), 1600.0, 1200.0, DisplayScale::Fit);
        assert_eq!(t.dest, avail());
        // 3200x600 fb into 800x600 → scale 0.25 → dest 800x150 centered at y=225.
        let t = ViewTransform::compute(avail(), 3200.0, 600.0, DisplayScale::Fit);
        assert_eq!(t.dest.min, Pos2::new(0.0, 225.0));
        assert_eq!(t.dest.max, Pos2::new(800.0, 375.0));
    }

    #[test]
    fn one_to_one_and_stretch() {
        let t = ViewTransform::compute(avail(), 1920.0, 1080.0, DisplayScale::OneToOne);
        assert_eq!(t.dest.max, Pos2::new(1920.0, 1080.0));
        let t = ViewTransform::compute(avail(), 640.0, 480.0, DisplayScale::Stretch);
        assert_eq!(t.dest, avail());
    }

    #[test]
    fn coordinate_mapping_roundtrip() {
        let t = ViewTransform::compute(avail(), 1600.0, 1200.0, DisplayScale::Fit);
        assert_eq!(t.screen_to_fb(Pos2::new(0.0, 0.0)), Some((0, 0)));
        // Floor quantization at 0.5 scale: screen px 799 → fb 1598.
        assert_eq!(t.screen_to_fb(Pos2::new(799.0, 599.0)), Some((1598, 1198)));
        assert_eq!(t.screen_to_fb(Pos2::new(400.0, 300.0)), Some((800, 600)));
        // Outside → None
        assert_eq!(t.screen_to_fb(Pos2::new(-1.0, 100.0)), None);
        assert_eq!(t.screen_to_fb(Pos2::new(801.0, 300.0)), None);
    }

    #[test]
    fn stretch_maps_full_rect() {
        let t = ViewTransform::compute(avail(), 640.0, 480.0, DisplayScale::Stretch);
        assert_eq!(t.screen_to_fb(Pos2::new(0.0, 0.0)), Some((0, 0)));
        assert_eq!(t.screen_to_fb(Pos2::new(799.0, 599.0)), Some((639, 479)));
    }

    #[test]
    fn wheel_notches() {
        let mut w = WheelState::default();
        w.feed(0.0, 50.0); // one notch (main.rs maps LineDelta 1.0 → 50 points)
        assert_eq!(w.pending, vec![4]);
        w.pending.clear();
        w.feed(0.0, -100.0);
        assert_eq!(w.pending, vec![5, 5]);
        w.pending.clear();
        w.feed(-60.0, 0.0);
        assert_eq!(w.pending, vec![6]);
        w.pending.clear();
        w.feed(10.0, 10.0); // below notch: nothing emitted yet...
        assert!(w.pending.is_empty());
        // ...but the remainder is carried: 10 + 40 crosses one notch.
        w.feed(0.0, 40.0);
        assert_eq!(w.pending, vec![4]);
        w.clear();
        assert!(w.pending.is_empty());
        w.feed(0.0, 49.0);
        assert!(w.pending.is_empty(), "clear() must reset the remainder too");
    }

    #[test]
    fn wheel_multiplier_repeats_per_notch() {
        let mut w = WheelState::default();
        assert_eq!(w.multiplier, 1, "default is one press per notch");
        w.multiplier = 3;
        w.feed(0.0, -50.0); // one notch down → 3 presses
        assert_eq!(w.pending, vec![5, 5, 5]);
        w.pending.clear();
        w.feed(25.0, 40.0); // sub-notch on both axes: nothing yet
        assert!(w.pending.is_empty());
        w.feed(25.0, 10.0); // crosses one notch each axis
        assert_eq!(w.pending, vec![4, 4, 4, 7, 7, 7]);
        // A huge fling is capped, not queued unboundedly.
        w.pending.clear();
        w.feed(0.0, -50_000.0);
        assert_eq!(w.pending.len(), MAX_PENDING_WHEEL);
        // Zero multiplier (stale config) behaves as 1.
        w.clear();
        w.multiplier = 0;
        w.feed(0.0, -50.0);
        assert_eq!(w.pending, vec![5]);
    }

    #[test]
    fn tile_grid_covers_frame() {
        let tiles = tile_rects(1920, 1080);
        assert_eq!(tiles.len(), 8 * 5);
        // Row-major: first & last-extent checks incl. clipped edges.
        assert_eq!(tiles[0], (0, 0, 256, 256));
        assert_eq!(tiles[7], (1792, 0, 128, 256));
        assert_eq!(*tiles.last().unwrap(), (1792, 1024, 128, 56));
        let area: u32 = tiles.iter().map(|t| t.2 * t.3).sum();
        assert_eq!(area, 1920 * 1080);
        // Small frame: single partial tile.
        assert_eq!(tile_rects(100, 50), vec![(0, 0, 100, 50)]);
        assert!(tile_rects(0, 0).is_empty());
    }

    #[test]
    fn gather_tile_strides_and_dest_mapping() {
        // 4x2 frame, pixel value = global pixel index.
        let mut src = vec![0u8; 4 * 2 * 4];
        for i in 0..8 {
            src[i * 4..i * 4 + 4].fill(i as u8);
        }
        let t = gather_tile(&src, 4, (2, 0, 2, 2));
        assert_eq!(t.len(), 16);
        assert_eq!(&t[0..4], &[2, 2, 2, 2]);
        assert_eq!(&t[4..8], &[3, 3, 3, 3]);
        assert_eq!(&t[8..12], &[6, 6, 6, 6]);
        assert_eq!(&t[12..16], &[7, 7, 7, 7]);

        let dest = Rect::from_min_size(Pos2::new(10.0, 20.0), Vec2::new(400.0, 200.0));
        let sub = tile_dest_rect(dest, (4, 2), (2, 0, 2, 2));
        assert_eq!(sub.min, Pos2::new(210.0, 20.0));
        assert_eq!(sub.max, Pos2::new(410.0, 220.0));

        assert!(rects_intersect(256, 0, 256, 256, &[(300, 10, 5, 5)]));
        assert!(!rects_intersect(256, 0, 256, 256, &[(0, 0, 256, 256)])); // touching edge only
        assert!(!rects_intersect(0, 0, 10, 10, &[]));
    }

    #[test]
    fn pointer_bits() {
        assert_eq!(pointer_bit(egui::PointerButton::Primary), 1);
        assert_eq!(pointer_bit(egui::PointerButton::Middle), 2);
        assert_eq!(pointer_bit(egui::PointerButton::Secondary), 4);
        assert_eq!(WheelState::button_bit(4), 0b01000);
        assert_eq!(WheelState::button_bit(5), 0b10000);
        assert_eq!(WheelState::button_bit(6), 0b100000);
        assert_eq!(WheelState::button_bit(7), 0b1000000);
    }
}
