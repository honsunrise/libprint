//! Pure-Rust ZPL II label protocol encoder.

use std::fmt::Write as _;

use crate::error::PrintError;
use crate::label::{LabelElement, LabelSpec};
use crate::raster::{MonoBitmap, QrEccLevel};

const MAX_ZPL_GFA_BYTES: usize = 99_999;

/// Fluent ZPL II command encoder.
#[derive(Debug, Clone, Default)]
pub struct ZplEncoder {
    buf: String,
}

impl ZplEncoder {
    /// Creates an empty ZPL encoder.
    pub fn new() -> Self {
        Self { buf: String::new() }
    }

    /// Starts a label format (`^XA`).
    pub fn start(&mut self) -> &mut Self {
        self.buf.push_str("^XA\n");
        self
    }

    /// Ends a label format (`^XZ`).
    pub fn end(&mut self) -> &mut Self {
        self.buf.push_str("^XZ\n");
        self
    }

    /// Sets print width in dots (`^PW`).
    pub fn label_width(&mut self, dots: u32) -> &mut Self {
        let _ = writeln!(self.buf, "^PW{dots}");
        self
    }

    /// Sets label length in dots (`^LL`).
    pub fn label_length(&mut self, dots: u32) -> &mut Self {
        let _ = writeln!(self.buf, "^LL{dots}");
        self
    }

    /// Sets media darkness offset (`^MD`, clamped to `-30..=30`).
    pub fn darkness(&mut self, level: i32) -> &mut Self {
        let clamped = level.clamp(-30, 30);
        let _ = writeln!(self.buf, "^MD{clamped}");
        self
    }

    /// Emits a scalable font text field (`^FOx,y^A0{orient},h,w^FD...^FS`).
    ///
    /// Uses `^FH_` field-hex escaping automatically when `text` contains `^`, `~`, or control bytes
    /// so characters are preserved losslessly without allowing ZPL command injection.
    pub fn text(
        &mut self,
        x: u32,
        y: u32,
        font_height: u32,
        font_width: u32,
        rotation: u16,
        text: &str,
    ) -> &mut Self {
        let orient = zpl_orientation(rotation);
        let (fh, safe) = encode_zpl_field(text);
        let _ = writeln!(self.buf, "^FO{x},{y}^A0{orient},{font_height},{font_width}{fh}^FD{safe}^FS");
        self
    }

    /// Emits a Code 128 barcode (`^FOx,y^BYw^BC{orient},h,Y|N,N,N^FD...^FS`).
    #[allow(clippy::too_many_arguments)]
    pub fn barcode_code128(
        &mut self,
        x: u32,
        y: u32,
        height: u32,
        module_width: u16,
        show_text: bool,
        rotation: u16,
        data: &str,
    ) -> Result<&mut Self, PrintError> {
        if data.is_empty() {
            return Err(PrintError::InvalidArgument("ZPL barcode data must not be empty".to_owned()));
        }
        if !data.bytes().all(|b| (0x20..=0x7E).contains(&b)) {
            return Err(PrintError::InvalidArgument(
                "ZPL Code 128 barcode data must contain printable ASCII characters only".to_owned(),
            ));
        }
        let orient = zpl_orientation(rotation);
        let w = module_width.clamp(1, 10);
        let line_flag = if show_text { 'Y' } else { 'N' };
        let (fh, safe) = encode_zpl_field(data);
        let _ = writeln!(self.buf, "^FO{x},{y}^BY{w}^BC{orient},{height},{line_flag},N,N{fh}^FD{safe}^FS");
        Ok(self)
    }

    /// Emits a QR code (`^FOx,y^BQN,2,{mag}^FD{ecc}A,{data}^FS`).
    pub fn qr(
        &mut self,
        x: u32,
        y: u32,
        magnification: u16,
        ecc: QrEccLevel,
        data: &str,
    ) -> Result<&mut Self, PrintError> {
        if data.is_empty() {
            return Err(PrintError::InvalidArgument("ZPL QR data must not be empty".to_owned()));
        }
        if data.contains('\0') {
            return Err(PrintError::InvalidArgument("ZPL QR data must not contain NUL bytes".to_owned()));
        }
        let mag = magnification.clamp(1, 10);
        let ecc_char = ecc.letter();
        let (fh, safe) = encode_zpl_field(data);
        let _ = writeln!(self.buf, "^FO{x},{y}^BQN,2,{mag}{fh}^FD{ecc_char}A,{safe}^FS");
        Ok(self)
    }

    /// Emits a graphic box or solid rule (`^FOx,y^GBw,h,t,B,r^FS`).
    pub fn graphic_box(
        &mut self,
        x: u32,
        y: u32,
        width: u32,
        height: u32,
        thickness: u32,
        rounding: u16,
    ) -> &mut Self {
        let t = thickness.max(1);
        let r = rounding.min(8);
        let _ = writeln!(self.buf, "^FO{x},{y}^GB{width},{height},{t},B,{r}^FS");
        self
    }

    /// Emits an ASCII-hex monochrome graphic (`^FOx,y^GFA,{total},{total},{bpr},{hex}^FS`).
    ///
    /// Automatically splits bitmaps larger than ZPL II's 99,999-byte `^GF` limit into contiguous
    /// horizontal row strips.
    pub fn graphic_bitmap(&mut self, x: u32, y: u32, bitmap: &MonoBitmap) -> Result<&mut Self, PrintError> {
        bitmap.validate()?;
        let bpr = bitmap.bytes_per_row as usize;
        if bpr > MAX_ZPL_GFA_BYTES {
            return Err(PrintError::InvalidArgument(format!(
                "bitmap row width ({bpr} bytes) exceeds ZPL ^GFA 99,999-byte limit"
            )));
        }
        let total = bitmap.data.len();
        if total <= MAX_ZPL_GFA_BYTES {
            let hex = bitmap.to_zpl_hex();
            let _ = writeln!(self.buf, "^FO{x},{y}^GFA,{total},{total},{bpr},{hex}^FS");
            return Ok(self);
        }

        let max_rows_per_strip = MAX_ZPL_GFA_BYTES / bpr;
        let total_rows = bitmap.height as usize;
        let mut row_offset = 0usize;
        while row_offset < total_rows {
            let strip_rows = (total_rows - row_offset).min(max_rows_per_strip);
            let strip_y = y
                .checked_add(u32::try_from(row_offset).map_err(|_| {
                    PrintError::InvalidArgument("ZPL bitmap vertical coordinate overflow".to_owned())
                })?)
                .ok_or_else(|| {
                    PrintError::InvalidArgument("ZPL bitmap vertical coordinate overflow".to_owned())
                })?;
            let byte_start = row_offset * bpr;
            let byte_end = byte_start + strip_rows * bpr;
            let strip_bytes = &bitmap.data[byte_start..byte_end];
            let hex = encode_hex_upper(strip_bytes);
            let strip_len = strip_bytes.len();
            let _ = writeln!(self.buf, "^FO{x},{strip_y}^GFA,{strip_len},{strip_len},{bpr},{hex}^FS");
            row_offset += strip_rows;
        }
        Ok(self)
    }

    /// Sets print quantity (`^PQ`).
    pub fn quantity(&mut self, copies: u32) -> &mut Self {
        let _ = writeln!(self.buf, "^PQ{}", copies.max(1));
        self
    }

    /// Returns the generated ZPL script as a UTF-8 string slice.
    pub fn as_str(&self) -> &str {
        &self.buf
    }

    /// Consumes the encoder and returns the ZPL II byte stream.
    pub fn finish(self) -> Vec<u8> {
        self.buf.into_bytes()
    }
}

fn zpl_orientation(rotation: u16) -> char {
    match rotation % 360 {
        90 => 'R',
        180 => 'I',
        270 => 'B',
        _ => 'N',
    }
}

fn encode_hex_upper(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(bytes.len().saturating_mul(2));
    for &byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0F) as usize] as char);
    }
    out
}

fn encode_zpl_field(input: &str) -> (&'static str, String) {
    let needs_fh = input.chars().any(|c| c == '^' || c == '~' || c.is_control());
    if !needs_fh {
        return ("", input.to_owned());
    }
    let mut out = String::with_capacity(input.len() + 8);
    for c in input.chars() {
        if c == '^' || c == '~' || c == '_' || c.is_control() {
            let mut utf8 = [0u8; 4];
            for b in c.encode_utf8(&mut utf8).as_bytes() {
                let _ = write!(out, "_{b:02X}");
            }
        } else {
            out.push(c);
        }
    }
    ("^FH_", out)
}

fn validate_positive_mm(value: f64, name: &str) -> Result<f64, PrintError> {
    if !value.is_finite() || value <= 0.0 || value > 10_000.0 {
        return Err(PrintError::InvalidArgument(format!(
            "ZPL {name} must be a finite positive number <= 10000 mm (got {value})"
        )));
    }
    Ok(value)
}

/// Compiles a declarative [`LabelSpec`] into a ZPL II byte stream.
pub fn encode_zpl(spec: &LabelSpec) -> Result<Vec<u8>, PrintError> {
    let dpi = f64::from(spec.dpi.unwrap_or(203).max(72));
    let width_dots = match spec.width_dots {
        Some(dots) => dots,
        None => {
            let mm = validate_positive_mm(spec.width_mm.unwrap_or(100.0), "width_mm")?;
            ((mm * dpi) / 25.4).round() as u32
        },
    };
    let height_dots = match spec.height_dots {
        Some(dots) => dots,
        None => {
            let mm = validate_positive_mm(spec.height_mm.unwrap_or(60.0), "height_mm")?;
            ((mm * dpi) / 25.4).round() as u32
        },
    };

    let mut enc = ZplEncoder::new();
    enc.start();
    enc.label_width(width_dots);
    enc.label_length(height_dots);
    if let Some(darkness) = spec.darkness {
        enc.darkness(darkness);
    }

    for elem in &spec.elements {
        match elem {
            LabelElement::Text {
                x,
                y,
                text,
                font_height,
                font_width,
                rotation,
                ..
            } => {
                let h = font_height.unwrap_or(32).max(8);
                let w = font_width.unwrap_or(h).max(8);
                enc.text(*x, *y, h, w, rotation.unwrap_or(0), text);
            },
            LabelElement::Barcode {
                x,
                y,
                data,
                height,
                module_width,
                show_text,
                rotation,
                ..
            } => {
                enc.barcode_code128(
                    *x,
                    *y,
                    height.unwrap_or(80).max(10),
                    module_width.unwrap_or(2),
                    show_text.unwrap_or(true),
                    rotation.unwrap_or(0),
                    data,
                )?;
            },
            LabelElement::Qr {
                x,
                y,
                data,
                size,
                ecc,
                ..
            } => {
                enc.qr(*x, *y, size.unwrap_or(5), ecc.unwrap_or(QrEccLevel::Medium), data)?;
            },
            LabelElement::Box {
                x,
                y,
                width,
                height,
                thickness,
                rounding,
            } => {
                enc.graphic_box(*x, *y, *width, *height, thickness.unwrap_or(2), rounding.unwrap_or(0));
            },
            LabelElement::Line { x, y, width, height } => {
                let t = (*width).min(*height).max(1);
                enc.graphic_box(*x, *y, *width, *height, t, 0);
            },
            LabelElement::Bitmap { x, y, bitmap } => {
                enc.graphic_bitmap(*x, *y, bitmap)?;
            },
        }
    }

    enc.quantity(spec.copies.unwrap_or(1));
    enc.end();
    Ok(enc.finish())
}
