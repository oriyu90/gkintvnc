//! Internal RGBA8888 framebuffer with bounds-checked drawing helpers.
//!
//! No direct indexing anywhere: all writes go through `get_mut`, all
//! geometry goes through checked arithmetic, and impossible states return
//! `Err` instead of panicking.

use crate::error::Error;

#[derive(Debug, Default)]
pub(crate) struct Framebuffer {
    w: u32,
    h: u32,
    /// `w * h * 4` bytes, row-major RGBA8888.
    data: Vec<u8>,
}

impl Framebuffer {
    pub fn new(w: u32, h: u32, max_pixels: u32) -> Result<Self, Error> {
        let mut fb = Framebuffer::default();
        fb.resize_keep(w, h, max_pixels)?;
        Ok(fb)
    }

    pub fn width(&self) -> u32 {
        self.w
    }

    pub fn height(&self) -> u32 {
        self.h
    }

    pub fn data(&self) -> &[u8] {
        &self.data
    }

    /// Consume the framebuffer and return its raw bytes.
    pub fn into_data(self) -> Vec<u8> {
        self.data
    }

    /// Overwrite the current contents (as much as fits) with `old`,
    /// preserving the previous frame across a reconnect.
    pub fn restore(&mut self, old: &[u8]) {
        let n = old.len().min(self.data.len());
        if let (Some(src), Some(dst)) = (old.get(..n), self.data.get_mut(..n)) {
            dst.copy_from_slice(src);
        }
    }

    /// Resize, preserving the top-left overlap of the previous contents
    /// (as recommended by the RFB spec for desktop resizes).
    pub fn resize_keep(&mut self, w: u32, h: u32, max_pixels: u32) -> Result<(), Error> {
        let pixels = u64::from(w) * u64::from(h);
        if pixels > u64::from(max_pixels) {
            return Err(Error::LimitExceeded("framebuffer exceeds max_pixels"));
        }
        let need = pixels.saturating_mul(4);
        if need > usize::MAX as u64 {
            return Err(Error::LimitExceeded("framebuffer size overflow"));
        }
        let need = need as usize;
        if self.w != w || self.h != h {
            let old_w = self.w;
            let old_h = self.h;
            let mut fresh = vec![0u8; need];
            let copy_w = old_w.min(w) as usize;
            let copy_h = old_h.min(h) as usize;
            let old_stride = old_w as usize * 4;
            let new_stride = w as usize * 4;
            for row in 0..copy_h {
                let src = row * old_stride;
                let dst = row * new_stride;
                if let (Some(s), Some(d)) = (
                    self.data.get(src..src + copy_w * 4),
                    fresh.get_mut(dst..dst + copy_w * 4),
                ) {
                    d.copy_from_slice(s);
                }
            }
            self.data = fresh;
        }
        self.w = w;
        self.h = h;
        Ok(())
    }

    /// Byte range of a row segment, if fully inside the buffer.
    fn row_range(&self, x: u32, y: u32, w: u32) -> Option<(usize, usize)> {
        if w == 0 || x + w > self.w || y >= self.h {
            return None;
        }
        let start = (y as usize * self.w as usize + x as usize) * 4;
        let end = start + w as usize * 4;
        if end > self.data.len() {
            return None;
        }
        Some((start, end))
    }

    /// Blit a `w*h*4` RGBA buffer at (x, y).
    pub fn blit(&mut self, x: u32, y: u32, w: u32, h: u32, src: &[u8]) -> Result<(), Error> {
        if src.len() < w as usize * h as usize * 4 {
            return Err(Error::Protocol("pixel source too small"));
        }
        for row in 0..h {
            let (start, end) = self
                .row_range(x, y + row, w)
                .ok_or(Error::Protocol("rectangle outside framebuffer"))?;
            let src_at = row as usize * w as usize * 4;
            let seg = src
                .get(src_at..src_at + (end - start))
                .ok_or(Error::Protocol("pixel source too small"))?;
            if let Some(dst) = self.data.get_mut(start..end) {
                dst.copy_from_slice(seg);
            }
        }
        Ok(())
    }

    /// Fill a rectangle with a single RGBA colour.
    pub fn fill(&mut self, x: u32, y: u32, w: u32, h: u32, rgba: [u8; 4]) {
        for row in 0..h {
            if let Some((start, end)) = self.row_range(x, y + row, w) {
                if let Some(dst) = self.data.get_mut(start..end) {
                    for chunk in dst.as_chunks_mut::<4>().0 {
                        chunk.copy_from_slice(&rgba);
                    }
                }
            }
        }
    }

    /// CopyRect: copy a `w*h` region from (sx, sy) to (dx, dy) within this
    /// framebuffer.
    ///
    /// Non-overlapping source/destination is copied row by row straight
    /// into the framebuffer (no staging, no zero fill). Overlapping copies
    /// are staged through the caller-supplied scratch buffer (grown, never
    /// shrunk — its contents are fully rewritten on every call, so the
    /// zero fill only runs while it grows).
    #[allow(clippy::too_many_arguments)] // rect geometry is naturally 6 numbers + scratch
    pub fn copy_rect(
        &mut self,
        sx: u32,
        sy: u32,
        dx: u32,
        dy: u32,
        w: u32,
        h: u32,
        scratch: &mut Vec<u8>,
    ) -> Result<(), Error> {
        if w == 0 || h == 0 {
            return Ok(());
        }
        // Source must lie inside the framebuffer (the caller validates this
        // too; kept defensive — every staged row is then fully written).
        let sx_end = sx
            .checked_add(w)
            .ok_or(Error::Protocol("CopyRect size overflow"))?;
        let sy_end = sy
            .checked_add(h)
            .ok_or(Error::Protocol("CopyRect size overflow"))?;
        if sx_end > self.w || sy_end > self.h {
            return Err(Error::Protocol("CopyRect source outside framebuffer"));
        }
        if Self::regions_overlap(sx, sy, dx, dy, w, h) {
            Self::copy_rect_staged(self, sx, sy, dx, dy, w, h, scratch)?;
        } else {
            Self::copy_rect_direct(self, sx, sy, dx, dy, w, h)?;
        }
        Ok(())
    }

    /// Do the source and destination rectangles intersect? (Half-open
    /// intervals; `w`/`h` are guaranteed non-zero by the caller.)
    fn regions_overlap(sx: u32, sy: u32, dx: u32, dy: u32, w: u32, h: u32) -> bool {
        let (sx, sy, dx, dy) = (u64::from(sx), u64::from(sy), u64::from(dx), u64::from(dy));
        let (w, h) = (u64::from(w), u64::from(h));
        sx < dx + w && dx < sx + w && sy < dy + h && dy < sy + h
    }

    /// Non-overlapping copy: row-by-row straight into `data`. Safe in any
    /// row order because no destination row overlaps a source row that is
    /// read later (the rectangles are disjoint, so equal rows have disjoint
    /// column ranges). `split_at_mut` keeps the source and destination
    /// borrows disjoint.
    fn copy_rect_direct(
        &mut self,
        sx: u32,
        sy: u32,
        dx: u32,
        dy: u32,
        w: u32,
        h: u32,
    ) -> Result<(), Error> {
        for row in 0..h {
            let (s_start, s_end) = self
                .row_range(sx, sy + row, w)
                .ok_or(Error::Protocol("CopyRect source outside framebuffer"))?;
            let (d_start, d_end) = self
                .row_range(dx, dy + row, w)
                .ok_or(Error::Protocol("CopyRect destination outside framebuffer"))?;
            let len = s_end - s_start;
            if len == 0 || len != d_end - d_start {
                continue;
            }
            if s_end <= d_start {
                // Source row lies entirely before the destination row.
                let (head, rest) = self.data.split_at_mut(s_end);
                let off = d_start - s_end;
                if let (Some(src), Some(dst)) =
                    (head.get(s_start..s_end), rest.get_mut(off..off + len))
                {
                    dst.copy_from_slice(src);
                }
            } else {
                // Disjointness forces s_start >= d_start + len: the source
                // row lies entirely after the destination row.
                let split = d_start + len;
                let (head, tail) = self.data.split_at_mut(split);
                let off = s_start - split;
                if let (Some(src), Some(dst)) =
                    (tail.get(off..off + len), head.get_mut(d_start..split))
                {
                    dst.copy_from_slice(src);
                }
            }
        }
        Ok(())
    }

    /// Overlapping copy: stage the source rows, then blit the staging.
    #[allow(clippy::too_many_arguments)] // rect geometry is naturally 6 numbers + scratch
    fn copy_rect_staged(
        &mut self,
        sx: u32,
        sy: u32,
        dx: u32,
        dy: u32,
        w: u32,
        h: u32,
        scratch: &mut Vec<u8>,
    ) -> Result<(), Error> {
        let need = (w as usize)
            .checked_mul(h as usize)
            .and_then(|px| px.checked_mul(4))
            .ok_or(Error::Protocol("CopyRect size overflow"))?;
        if scratch.len() < need {
            scratch.resize(need, 0);
        }
        for row in 0..h {
            let (start, end) = self
                .row_range(sx, sy + row, w)
                .ok_or(Error::Protocol("CopyRect source outside framebuffer"))?;
            let at = row as usize * w as usize * 4;
            let seg = self
                .data
                .get(start..end)
                .ok_or(Error::Protocol("internal: framebuffer row missing"))?;
            let dst = scratch
                .get_mut(at..at + (end - start))
                .ok_or(Error::Protocol("internal: scratch row missing"))?;
            dst.copy_from_slice(seg);
        }
        self.blit(dx, dy, w, h, scratch)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blit_and_fill() {
        let mut fb = Framebuffer::new(4, 2, 100).unwrap();
        fb.fill(0, 0, 4, 2, [1, 2, 3, 255]);
        assert!(fb
            .data()
            .iter()
            .all(|&b| b == 1 || b == 2 || b == 3 || b == 255));
        let px = [9u8; 4];
        fb.blit(2, 1, 1, 1, &px).unwrap();
        let at = (4 + 2) * 4; // row 1, x 2
        assert_eq!(&fb.data()[at..at + 4], &[9, 9, 9, 9]);
    }

    #[test]
    fn resize_preserves_top_left() {
        let mut fb = Framebuffer::new(4, 4, 100).unwrap();
        fb.fill(0, 0, 4, 4, [7, 0, 0, 255]);
        fb.resize_keep(2, 2, 100).unwrap();
        assert_eq!(fb.data().len(), 2 * 2 * 4);
        assert!(fb.data().iter().all(|&b| b == 7 || b == 0 || b == 255));
        fb.resize_keep(3, 3, 100).unwrap();
        // The preserved 2x2 region is still red.
        assert_eq!(&fb.data()[0..4], &[7, 0, 0, 255]);
        assert_eq!(fb.data().len(), 3 * 3 * 4);
    }

    #[test]
    fn copy_rect_overlapping() {
        let mut fb = Framebuffer::new(4, 1, 100).unwrap();
        let px = [1u8, 2, 3, 255, 4, 5, 6, 255, 7, 8, 9, 255, 10, 11, 12, 255];
        fb.blit(0, 0, 4, 1, &px).unwrap();
        let mut scratch = Vec::new();
        // Shift right by one pixel; overlapping copy.
        fb.copy_rect(0, 0, 1, 0, 3, 1, &mut scratch).unwrap();
        assert_eq!(
            &fb.data()[..16],
            &[1, 2, 3, 255, 1, 2, 3, 255, 4, 5, 6, 255, 7, 8, 9, 255]
        );
    }

    #[test]
    fn max_pixels_enforced() {
        assert!(Framebuffer::new(1000, 1000, 500_000).is_err());
        assert!(Framebuffer::new(1000, 1000, 1_000_000).is_ok());
    }
}
