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
/// (left/right). Each notch is one press+release pair.
///
/// Sub-notch remainders are carried across `feed` calls: trackpads and
/// high-resolution wheels deliver many small deltas, and discarding the
/// remainder of each event made scrolling appear dead on such devices.
#[derive(Default)]
pub struct WheelState {
    pub pending: Vec<u8>,
    acc_x: f32,
    acc_y: f32,
}

impl WheelState {
    /// egui raw_scroll_delta: positive y = wheel up. One "notch" ≈ 50px.
    pub fn feed(&mut self, dx: f32, dy: f32) {
        const NOTCH: f32 = 50.0;
        self.acc_y += dy;
        self.acc_x += dx;
        while self.acc_y >= NOTCH {
            self.pending.push(4); // up
            self.acc_y -= NOTCH;
        }
        while self.acc_y <= -NOTCH {
            self.pending.push(5); // down
            self.acc_y += NOTCH;
        }
        while self.acc_x >= NOTCH {
            self.pending.push(7); // right
            self.acc_x -= NOTCH;
        }
        while self.acc_x <= -NOTCH {
            self.pending.push(6); // left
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
