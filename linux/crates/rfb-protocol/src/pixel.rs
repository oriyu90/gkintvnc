//! Pixel format representation and conversion into RGBA8888 output bytes.
//!
//! The client always asks the server for [`RGBA8888_LE`] via SetPixelFormat,
//! but decoders are written against the format the server actually reports /
//! uses so that sloppy servers which ignore SetPixelFormat still render.

use crate::error::Error;

/// The pixel format this client requests: 32bpp, little-endian, true colour,
/// 8 bits per channel, R at bit 0, G at bit 8, B at bit 16.
///
/// A pixel value is therefore `R | G << 8 | B << 16` and the on-wire bytes
/// (little endian) are `[R, G, B, X]`; converting to RGBA output is a copy
/// plus an opaque alpha byte.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PixelFormat {
    pub bits_per_pixel: u8,
    pub depth: u8,
    pub big_endian: bool,
    pub true_colour: bool,
    pub red_max: u16,
    pub green_max: u16,
    pub blue_max: u16,
    pub red_shift: u8,
    pub green_shift: u8,
    pub blue_shift: u8,
}

pub const RGBA8888_LE: PixelFormat = PixelFormat {
    bits_per_pixel: 32,
    depth: 24,
    big_endian: false,
    true_colour: true,
    red_max: 255,
    green_max: 255,
    blue_max: 255,
    red_shift: 0,
    green_shift: 8,
    blue_shift: 16,
};

/// Which compact 3-byte pixel representation (CPIXEL) ZRLE uses, if any.
/// Mirrors TigerVNC's `isLowCPixel` / `isHighCPixel` logic.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CPixel {
    /// Value fits in the least significant 3 bytes and the format is little
    /// endian: CPIXEL = the 3 low bytes in little endian order.
    Low,
    /// Value fits in the most significant 3 bytes and the format is big
    /// endian: CPIXEL = the 3 high bytes in big endian order.
    High,
    /// No compaction: CPIXEL is a full PIXEL.
    Full,
}

impl PixelFormat {
    /// Validate a format received in ServerInit.
    pub fn validate(&self) -> Result<(), Error> {
        if !matches!(self.bits_per_pixel, 8 | 16 | 32) {
            return Err(Error::Protocol("unsupported bits-per-pixel"));
        }
        if self.depth == 0 || self.depth > self.bits_per_pixel {
            return Err(Error::Protocol("invalid colour depth"));
        }
        if !self.true_colour {
            return Err(Error::Unsupported("colour-map pixel formats"));
        }
        let bpp_bits = u64::from(self.bits_per_pixel);
        for (max, shift) in [
            (self.red_max, self.red_shift),
            (self.green_max, self.green_shift),
            (self.blue_max, self.blue_shift),
        ] {
            if u64::from(shift) >= bpp_bits {
                return Err(Error::Protocol("channel shift outside pixel"));
            }
            if u64::from(max) << shift >= 1u64 << bpp_bits {
                return Err(Error::Protocol("channel mask outside pixel"));
            }
        }
        Ok(())
    }

    pub fn bytes_per_pixel(&self) -> usize {
        (self.bits_per_pixel / 8) as usize
    }

    fn max_pixel_value(&self) -> u64 {
        (u64::from(self.red_max) << self.red_shift)
            | (u64::from(self.green_max) << self.green_shift)
            | (u64::from(self.blue_max) << self.blue_shift)
    }

    fn cpixel_mode(&self) -> CPixel {
        if self.bits_per_pixel != 32 || self.depth > 24 {
            return CPixel::Full;
        }
        let max = self.max_pixel_value();
        let fits_low3 = max < (1u64 << 24);
        let fits_high3 = max & 0xFF == 0;
        if fits_low3 && !self.big_endian {
            CPixel::Low
        } else if fits_high3 && self.big_endian {
            CPixel::High
        } else {
            CPixel::Full
        }
    }

    /// Bytes per CPIXEL (ZRLE/TRLE compact pixel). 3 for our requested
    /// 32bpp/24-bit little endian format.
    pub fn cpixel_len(&self) -> usize {
        match self.cpixel_mode() {
            CPixel::Full => self.bytes_per_pixel(),
            _ => 3,
        }
    }

    /// True when Tight transmits pixels (and palette entries) as raw
    /// `[R, G, B]` triplets (TPIXEL) instead of native pixel values.
    ///
    /// Per the Tight specification (NOTE 1) a TPIXEL is 3 bytes only when
    /// *true-colour*, *bits-per-pixel* is 32, *depth* is 24 and every
    /// channel is exactly 8 bits wide. A 32bpp/depth-32 (e.g. ARGB) format
    /// keeps full 4-byte PIXELs even with 8-bit channels.
    pub fn tight_is_888(&self) -> bool {
        self.bits_per_pixel == 32
            && self.depth == 24
            && self.red_max == 255
            && self.green_max == 255
            && self.blue_max == 255
    }

    /// Bytes per Tight true-colour / palette pixel.
    pub fn tight_pixel_len(&self) -> usize {
        if self.tight_is_888() {
            3
        } else {
            self.bytes_per_pixel()
        }
    }

    /// Read one full PIXEL (bytes_per_pixel bytes) honouring endianness.
    ///
    /// Returns `None` when `bytes` is shorter than one pixel (bounds-checked
    /// public API — no panic on short slices, DEBUG_REPORT R5).
    pub fn read_pixel(&self, bytes: &[u8]) -> Option<u32> {
        let n = self.bytes_per_pixel();
        let slice = bytes.get(..n)?;
        match n {
            1 => Some(u32::from(slice[0])),
            2 => Some(if self.big_endian {
                u32::from(u16::from_be_bytes([slice[0], slice[1]]))
            } else {
                u32::from(u16::from_le_bytes([slice[0], slice[1]]))
            }),
            _ => Some(if self.big_endian {
                u32::from_be_bytes([slice[0], slice[1], slice[2], slice[3]])
            } else {
                u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]])
            }),
        }
    }

    /// Read one CPIXEL (ZRLE compact pixel).
    ///
    /// Returns `None` when `bytes` is shorter than one CPIXEL (bounds-checked
    /// public API, DEBUG_REPORT R5).
    pub fn read_cpixel(&self, bytes: &[u8]) -> Option<u32> {
        match self.cpixel_mode() {
            CPixel::Low => {
                let s = bytes.get(..3)?;
                Some(u32::from(s[0]) | u32::from(s[1]) << 8 | u32::from(s[2]) << 16)
            }
            CPixel::High => {
                let s = bytes.get(..3)?;
                Some(u32::from(s[0]) << 8 | u32::from(s[1]) << 16 | u32::from(s[2]) << 24)
            }
            CPixel::Full => self.read_pixel(bytes),
        }
    }

    /// Convert a native pixel value into RGBA bytes (alpha = opaque).
    pub fn pixel_to_rgba(&self, pixel: u32) -> [u8; 4] {
        let r = Self::channel(pixel, self.red_shift, self.red_max);
        let g = Self::channel(pixel, self.green_shift, self.green_max);
        let b = Self::channel(pixel, self.blue_shift, self.blue_max);
        [r, g, b, 255]
    }

    fn channel(pixel: u32, shift: u8, max: u16) -> u8 {
        let m = u32::from(max);
        let v = (pixel >> shift) & m;
        if m == 0 {
            0
        } else if m == 255 {
            v as u8
        } else {
            ((v * 255 + m / 2) / m) as u8
        }
    }

    /// Convert `n` Tight-style RGB triplets (`[R, G, B]` literals, the form
    /// Tight uses for 8-bit-channel 32bpp formats) into RGBA.
    pub fn tight_rgb_to_rgba(&self, src: &[u8], n: usize, dst: &mut [u8]) -> Result<(), Error> {
        if !self.tight_is_888() {
            // Non-888 Tight formats transmit native pixels instead; callers
            // use `pixels_to_rgba` there.
            return Err(Error::Protocol("Tight RGB triplets with non-888 format"));
        }
        if src.len() < n * 3 || dst.len() < n * 4 {
            return Err(Error::Protocol("pixel buffer too small"));
        }
        for i in 0..n {
            let s = &src[i * 3..i * 3 + 3];
            let d = &mut dst[i * 4..i * 4 + 4];
            d[0] = s[0];
            d[1] = s[1];
            d[2] = s[2];
            d[3] = 255;
        }
        Ok(())
    }

    /// Convert `n` full PIXELs into RGBA.
    pub fn pixels_to_rgba(&self, src: &[u8], n: usize, dst: &mut [u8]) -> Result<(), Error> {
        let bpp = self.bytes_per_pixel();
        if src.len() < n * bpp || dst.len() < n * 4 {
            return Err(Error::Protocol("pixel buffer too small"));
        }
        if self.is_rgba_passthrough() {
            for i in 0..n {
                let s = &src[i * 4..i * 4 + 4];
                let d = &mut dst[i * 4..i * 4 + 4];
                d[0] = s[0];
                d[1] = s[1];
                d[2] = s[2];
                d[3] = 255;
            }
        } else {
            for i in 0..n {
                let pixel = self
                    .read_pixel(&src[i * bpp..])
                    .ok_or(Error::Protocol("pixel buffer too small"))?;
                dst[i * 4..i * 4 + 4].copy_from_slice(&self.pixel_to_rgba(pixel));
            }
        }
        Ok(())
    }

    /// Convert `n` CPIXELs into RGBA (ZRLE tiles and palettes).
    pub fn cpixels_to_rgba(&self, src: &[u8], n: usize, dst: &mut [u8]) -> Result<(), Error> {
        let cplen = self.cpixel_len();
        if src.len() < n * cplen || dst.len() < n * 4 {
            return Err(Error::Protocol("pixel buffer too small"));
        }
        for i in 0..n {
            let pixel = self
                .read_cpixel(&src[i * cplen..])
                .ok_or(Error::Protocol("cpixel buffer too small"))?;
            dst[i * 4..i * 4 + 4].copy_from_slice(&self.pixel_to_rgba(pixel));
        }
        Ok(())
    }

    fn is_rgba_passthrough(&self) -> bool {
        self.bits_per_pixel == 32
            && !self.big_endian
            && self.red_max == 255
            && self.green_max == 255
            && self.blue_max == 255
            && self.red_shift == 0
            && self.green_shift == 8
            && self.blue_shift == 16
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requested_format_is_valid_and_compact() {
        assert!(RGBA8888_LE.validate().is_ok());
        assert_eq!(RGBA8888_LE.bytes_per_pixel(), 4);
        assert_eq!(RGBA8888_LE.cpixel_len(), 3);
        assert!(RGBA8888_LE.tight_is_888());
        assert_eq!(RGBA8888_LE.tight_pixel_len(), 3);
    }

    #[test]
    fn passthrough_conversion() {
        let src = [0x11, 0x22, 0x33, 0x99];
        let mut dst = [0u8; 4];
        RGBA8888_LE.pixels_to_rgba(&src, 1, &mut dst).unwrap();
        assert_eq!(dst, [0x11, 0x22, 0x33, 255]);
    }

    #[test]
    fn big_endian_16bpp_conversion() {
        let pf = PixelFormat {
            bits_per_pixel: 16,
            depth: 16,
            big_endian: true,
            true_colour: true,
            red_max: 31,
            green_max: 63,
            blue_max: 31,
            red_shift: 11,
            green_shift: 5,
            blue_shift: 0,
        };
        assert!(pf.validate().is_ok());
        assert_eq!(pf.cpixel_len(), 2); // bpp 16 -> no compaction
                                        // 0bRRRRRGGGGGGBBBBB = 11111 111111 00000 = 0xFFE0
        let src = [0xFF, 0xE0];
        let mut dst = [0u8; 4];
        pf.pixels_to_rgba(&src, 1, &mut dst).unwrap();
        assert_eq!(dst, [255, 255, 0, 255]);
    }

    #[test]
    fn cpixel_high_mode() {
        // Big endian format whose channels live in the top 3 bytes.
        let pf = PixelFormat {
            bits_per_pixel: 32,
            depth: 24,
            big_endian: true,
            true_colour: true,
            red_max: 255,
            green_max: 255,
            blue_max: 255,
            red_shift: 8,
            green_shift: 16,
            blue_shift: 24,
        };
        assert_eq!(pf.cpixel_mode(), CPixel::High);
        assert_eq!(pf.cpixel_len(), 3);
        let mut dst = [0u8; 4];
        pf.cpixels_to_rgba(&[0x11, 0x22, 0x33], 1, &mut dst)
            .unwrap();
        // High CPIXEL places the bytes at bits 8/16/24: pixel = 0x33221100,
        // r=(>>8)&255=0x11, g=0x22, b=0x33 (roundtrip through the shifts).
        assert_eq!(dst, [0x11, 0x22, 0x33, 255]);
    }

    #[test]
    fn tight_tpixel_requires_depth_24() {
        // 32bpp/depth-32 ARGB with 8-bit channels: TPIXEL stays a full
        // 4-byte PIXEL per the Tight spec (NOTE 1).
        let argb = PixelFormat {
            bits_per_pixel: 32,
            depth: 32,
            big_endian: false,
            true_colour: true,
            red_max: 255,
            green_max: 255,
            blue_max: 255,
            red_shift: 8,
            green_shift: 16,
            blue_shift: 24,
        };
        assert!(argb.validate().is_ok());
        assert!(!argb.tight_is_888());
        assert_eq!(argb.tight_pixel_len(), 4);
        // The requested RGBA8888 (depth 24) keeps the 3-byte TPIXEL rule.
        assert!(RGBA8888_LE.tight_is_888());
        assert_eq!(RGBA8888_LE.tight_pixel_len(), 3);
    }

    #[test]
    fn read_pixel_and_cpixel_are_bounds_checked() {
        // R5: short slices must return None, never panic (pub API).
        assert_eq!(RGBA8888_LE.read_pixel(&[1, 2, 3]), None); // needs 4
        assert_eq!(RGBA8888_LE.read_pixel(&[]), None);
        assert_eq!(RGBA8888_LE.read_pixel(&[1, 2, 3, 4]), Some(0x04030201));
        assert_eq!(RGBA8888_LE.read_cpixel(&[1, 2]), None); // needs 3
        assert_eq!(RGBA8888_LE.read_cpixel(&[1, 2, 3]), Some(0x030201));
        // 16bpp format: read_pixel needs 2 bytes.
        let pf = PixelFormat {
            bits_per_pixel: 16,
            depth: 16,
            big_endian: true,
            true_colour: true,
            red_max: 31,
            green_max: 63,
            blue_max: 31,
            red_shift: 11,
            green_shift: 5,
            blue_shift: 0,
        };
        assert_eq!(pf.read_pixel(&[0xFF]), None);
        assert_eq!(pf.read_pixel(&[0xFF, 0xE0]), Some(0xFFE0));
        // CPixel::Full delegates to read_pixel (4-byte CPIXEL here).
        assert_eq!(pf.read_cpixel(&[0xFF]), None);
    }

    #[test]
    fn rejects_nonsense_formats() {
        let mut pf = RGBA8888_LE;
        pf.bits_per_pixel = 24;
        assert!(pf.validate().is_err());
        pf = RGBA8888_LE;
        pf.true_colour = false;
        assert!(pf.validate().is_err());
        pf = RGBA8888_LE;
        pf.red_shift = 32;
        assert!(pf.validate().is_err());
        pf = RGBA8888_LE;
        pf.red_max = 255;
        pf.red_shift = 30; // 255 << 30 does not fit in 32 bits
        assert!(pf.validate().is_err());
    }
}
