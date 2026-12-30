//! Pure-Rust 1-bit monochrome bitmap dithering and QR code rasterization.

#[cfg(feature = "nsh")]
use nsh_core::element::{JsObject, PropEnum};
use qrcode::{Color, EcLevel, QrCode};
use serde::{Deserialize, Serialize};

use crate::error::PrintError;

/// Monochrome conversion algorithm for RGBA and grayscale bitmaps.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "nsh", derive(PropEnum))]
pub enum DitherMode {
    /// Hard luminance threshold (`luminance < threshold` becomes a black dot).
    Threshold,
    /// Floyd-Steinberg error-diffusion dithering.
    #[default]
    FloydSteinberg,
}

/// QR code error correction level.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "nsh", derive(PropEnum))]
pub enum QrEccLevel {
    /// ~7% recovery capacity (L).
    Low,
    /// ~15% recovery capacity (M).
    #[default]
    Medium,
    /// ~25% recovery capacity (Q).
    Quartile,
    /// ~30% recovery capacity (H).
    High,
}

impl QrEccLevel {
    /// Returns the ESC/POS `GS ( k` error-correction byte (`48..=51`).
    pub fn escpos_code(self) -> u8 {
        match self {
            Self::Low => 48,
            Self::Medium => 49,
            Self::Quartile => 50,
            Self::High => 51,
        }
    }

    /// Returns the single-letter ECC designator used by ZPL (`^BQ`) and TSPL (`QRCODE`).
    pub fn letter(self) -> char {
        match self {
            Self::Low => 'L',
            Self::Medium => 'M',
            Self::Quartile => 'Q',
            Self::High => 'H',
        }
    }

    fn to_qrcode_ec(self) -> EcLevel {
        match self {
            Self::Low => EcLevel::L,
            Self::Medium => EcLevel::M,
            Self::Quartile => EcLevel::Q,
            Self::High => EcLevel::H,
        }
    }
}

/// Packed 1-bit-per-pixel monochrome bitmap ready for thermal printer graphics commands.
///
/// Each row is packed MSB-first into `bytes_per_row = width.div_ceil(8)` bytes, where bit `1`
/// represents a dark (printed) dot and bit `0` represents white paper. Trailing padding bits in
/// the final byte of each row are zeroed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "nsh", derive(JsObject))]
pub struct MonoBitmap {
    /// Bitmap width in pixels (dots).
    pub width: u32,
    /// Bitmap height in pixels (dots).
    pub height: u32,
    /// Number of packed bytes per horizontal scanline (`ceil(width / 8)`).
    pub bytes_per_row: u32,
    /// Packed 1-bit monochrome pixel data (`bytes_per_row * height` bytes).
    pub data: Vec<u8>,
}

const MAX_BITMAP_BYTES: usize = 64 * 1024 * 1024;

impl MonoBitmap {
    /// Creates a blank (all-white) monochrome bitmap of the requested dimensions.
    pub fn new_blank(width: u32, height: u32) -> Result<Self, PrintError> {
        if width == 0 || height == 0 {
            return Err(PrintError::InvalidArgument(
                "bitmap width and height must both be greater than zero".to_owned(),
            ));
        }
        let bytes_per_row = width.div_ceil(8);
        let total_bytes = (bytes_per_row as usize)
            .checked_mul(height as usize)
            .ok_or_else(|| PrintError::InvalidArgument("bitmap dimensions overflow".to_owned()))?;
        if total_bytes > MAX_BITMAP_BYTES {
            return Err(PrintError::InvalidArgument(format!(
                "bitmap byte size ({total_bytes}) exceeds maximum allowed ({MAX_BITMAP_BYTES} bytes)"
            )));
        }
        let mut data = Vec::new();
        data.try_reserve_exact(total_bytes)
            .map_err(|err| PrintError::Render(format!("bitmap allocation failed: {err}")))?;
        data.resize(total_bytes, 0u8);
        Ok(Self {
            width,
            height,
            bytes_per_row,
            data,
        })
    }

    /// Validates that `bytes_per_row` and `data.len()` match `width` and `height`.
    pub fn validate(&self) -> Result<(), PrintError> {
        if self.width == 0 || self.height == 0 {
            return Err(PrintError::InvalidArgument(
                "bitmap width and height must both be greater than zero".to_owned(),
            ));
        }
        let expected_bpr = self.width.div_ceil(8);
        if self.bytes_per_row != expected_bpr {
            return Err(PrintError::InvalidArgument(format!(
                "bitmap bytes_per_row ({}) does not match ceil(width / 8) ({expected_bpr})",
                self.bytes_per_row
            )));
        }
        let expected_len = (expected_bpr as usize)
            .checked_mul(self.height as usize)
            .ok_or_else(|| PrintError::InvalidArgument("bitmap dimensions overflow".to_owned()))?;
        if self.data.len() != expected_len {
            return Err(PrintError::InvalidArgument(format!(
                "bitmap data length ({}) does not match expected {expected_len} bytes",
                self.data.len()
            )));
        }
        Ok(())
    }

    /// Returns whether pixel `(x, y)` is set (dark/printed).
    ///
    /// Returns `false` if `(x, y)` is out of bounds or if `data` is shorter than implied by `bytes_per_row`.
    pub fn get_pixel(&self, x: u32, y: u32) -> bool {
        if x >= self.width || y >= self.height {
            return false;
        }
        let Some(byte_idx) = (y as usize)
            .checked_mul(self.bytes_per_row as usize)
            .and_then(|row| row.checked_add((x as usize) / 8))
        else {
            return false;
        };
        let Some(&byte) = self.data.get(byte_idx) else {
            return false;
        };
        let bit_mask = 0x80u8 >> (x % 8);
        (byte & bit_mask) != 0
    }

    /// Sets or clears pixel `(x, y)` (no-op if out of bounds or `data` is short).
    pub fn set_pixel(&mut self, x: u32, y: u32, dark: bool) {
        if x >= self.width || y >= self.height {
            return;
        }
        let Some(byte_idx) = (y as usize)
            .checked_mul(self.bytes_per_row as usize)
            .and_then(|row| row.checked_add((x as usize) / 8))
        else {
            return;
        };
        let Some(slot) = self.data.get_mut(byte_idx) else {
            return;
        };
        let bit_mask = 0x80u8 >> (x % 8);
        if dark {
            *slot |= bit_mask;
        } else {
            *slot &= !bit_mask;
        }
    }

    /// Counts the total number of dark (printed) pixels in the bitmap.
    pub fn dark_pixel_count(&self) -> u64 {
        let mut count = 0u64;
        for y in 0..self.height {
            for x in 0..self.width {
                if self.get_pixel(x, y) {
                    count += 1;
                }
            }
        }
        count
    }

    /// Encodes the bitmap bytes as uppercase ASCII hexadecimal for ZPL `^GFA`.
    pub fn to_zpl_hex(&self) -> String {
        const HEX: &[u8; 16] = b"0123456789ABCDEF";
        let mut out = String::with_capacity(self.data.len().saturating_mul(2));
        for &byte in &self.data {
            out.push(HEX[(byte >> 4) as usize] as char);
            out.push(HEX[(byte & 0x0F) as usize] as char);
        }
        out
    }

    /// Returns a compact ASCII art preview (`#` = dark dot, `.` = white) for inspection/testing.
    pub fn to_ascii_preview(&self) -> String {
        let cap = (self.width as usize)
            .saturating_add(1)
            .saturating_mul(self.height as usize)
            .min(16 * 1024 * 1024);
        let mut out = String::with_capacity(cap);
        for y in 0..self.height {
            for x in 0..self.width {
                out.push(if self.get_pixel(x, y) { '#' } else { '.' });
            }
            if y + 1 < self.height {
                out.push('\n');
            }
        }
        out
    }
}

/// Converts an 8-bit grayscale buffer (`width * height` bytes) into a packed 1-bit [`MonoBitmap`].
///
/// Pixels with luminance strictly below `threshold` (clamped to `0..=255`, typically `128`) are
/// emitted as dark dots (`1`).
pub fn dither_grayscale(
    gray: &[u8],
    width: u32,
    height: u32,
    mode: DitherMode,
    threshold: u16,
) -> Result<MonoBitmap, PrintError> {
    if width == 0 || height == 0 {
        return Err(PrintError::InvalidArgument(
            "image width and height must both be greater than zero".to_owned(),
        ));
    }
    let pixel_count = (width as usize)
        .checked_mul(height as usize)
        .ok_or_else(|| PrintError::InvalidArgument("image dimensions overflow".to_owned()))?;
    if gray.len() != pixel_count {
        return Err(PrintError::InvalidArgument(format!(
            "grayscale buffer length ({}) does not match width * height ({pixel_count})",
            gray.len()
        )));
    }
    let lum: Vec<f32> = gray.iter().map(|&v| f32::from(v)).collect();
    dither_luminance(lum, width, height, mode, threshold.min(255) as f32)
}

/// Converts an RGBA8888 buffer (`width * height * 4` bytes) into a packed 1-bit [`MonoBitmap`].
///
/// Transparent pixels are composited onto a white background before Rec. 709 luminance extraction.
pub fn dither_rgba(
    rgba: &[u8],
    width: u32,
    height: u32,
    mode: DitherMode,
    threshold: u16,
) -> Result<MonoBitmap, PrintError> {
    if width == 0 || height == 0 {
        return Err(PrintError::InvalidArgument(
            "image width and height must both be greater than zero".to_owned(),
        ));
    }
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|px| px.checked_mul(4))
        .ok_or_else(|| PrintError::InvalidArgument("image dimensions overflow".to_owned()))?;
    if rgba.len() != expected {
        return Err(PrintError::InvalidArgument(format!(
            "RGBA buffer length ({}) does not match width * height * 4 ({expected})",
            rgba.len()
        )));
    }

    let mut lum = Vec::with_capacity((width as usize) * (height as usize));
    let (chunks, _) = rgba.as_chunks::<4>();
    for px in chunks {
        let r = f32::from(px[0]);
        let g = f32::from(px[1]);
        let b = f32::from(px[2]);
        let a = f32::from(px[3]) / 255.0;
        let gray = 0.2126 * r + 0.7152 * g + 0.0722 * b;
        let blended = a * gray + (1.0 - a) * 255.0;
        lum.push(blended);
    }

    dither_luminance(lum, width, height, mode, threshold.min(255) as f32)
}

fn dither_luminance(
    mut lum: Vec<f32>,
    width: u32,
    height: u32,
    mode: DitherMode,
    threshold: f32,
) -> Result<MonoBitmap, PrintError> {
    let mut bitmap = MonoBitmap::new_blank(width, height)?;
    let w = width as usize;
    let h = height as usize;

    match mode {
        DitherMode::Threshold => {
            for y in 0..h {
                for x in 0..w {
                    if lum[y * w + x] < threshold {
                        bitmap.set_pixel(x as u32, y as u32, true);
                    }
                }
            }
        },
        DitherMode::FloydSteinberg => {
            for y in 0..h {
                for x in 0..w {
                    let idx = y * w + x;
                    let old_val = lum[idx].clamp(0.0, 255.0);
                    let dark = old_val < threshold;
                    let new_val = if dark { 0.0 } else { 255.0 };
                    bitmap.set_pixel(x as u32, y as u32, dark);
                    let err = old_val - new_val;

                    if x + 1 < w {
                        lum[idx + 1] += err * (7.0 / 16.0);
                    }
                    if y + 1 < h {
                        let next_row = (y + 1) * w;
                        if x > 0 {
                            lum[next_row + x - 1] += err * (3.0 / 16.0);
                        }
                        lum[next_row + x] += err * (5.0 / 16.0);
                        if x + 1 < w {
                            lum[next_row + x + 1] += err * (1.0 / 16.0);
                        }
                    }
                }
            }
        },
    }

    Ok(bitmap)
}

/// Rasterizes a QR code for `content` into a packed 1-bit [`MonoBitmap`].
///
/// - `module_size`: pixels per QR module (`1..=32`).
/// - `quiet_zone`: border width in QR modules (`0..=16`, typically `2` or `4`).
pub fn rasterize_qr(
    content: &str,
    module_size: u16,
    quiet_zone: u16,
    ecc: QrEccLevel,
) -> Result<MonoBitmap, PrintError> {
    if content.is_empty() {
        return Err(PrintError::InvalidArgument("QR content must not be empty".to_owned()));
    }
    if module_size == 0 || module_size > 32 {
        return Err(PrintError::InvalidArgument(
            "QR module_size must be between 1 and 32".to_owned(),
        ));
    }
    if quiet_zone > 16 {
        return Err(PrintError::InvalidArgument(
            "QR quiet_zone must be between 0 and 16 modules".to_owned(),
        ));
    }

    let code = QrCode::with_error_correction_level(content.as_bytes(), ecc.to_qrcode_ec())
        .map_err(|err| PrintError::Render(format!("QR generation failed: {err}")))?;

    let matrix_size = code.width();
    let total_modules = matrix_size + 2 * (quiet_zone as usize);
    let pixel_dim = (total_modules as u32)
        .checked_mul(u32::from(module_size))
        .ok_or_else(|| PrintError::Render("QR bitmap dimensions overflow".to_owned()))?;

    let mut bitmap = MonoBitmap::new_blank(pixel_dim, pixel_dim)?;
    let scale = u32::from(module_size);
    let qz = quiet_zone as usize;

    for my in 0..matrix_size {
        for mx in 0..matrix_size {
            if code[(mx, my)] == Color::Dark {
                let px_start = ((mx + qz) as u32) * scale;
                let py_start = ((my + qz) as u32) * scale;
                for dy in 0..scale {
                    for dx in 0..scale {
                        bitmap.set_pixel(px_start + dx, py_start + dy, true);
                    }
                }
            }
        }
    }

    Ok(bitmap)
}
