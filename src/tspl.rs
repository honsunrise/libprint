//! Pure-Rust TSPL / TSPL2 thermal label protocol encoder.

use std::io::Write as _;

use crate::error::PrintError;
use crate::label::{LabelElement, LabelSpec};
use crate::raster::{MonoBitmap, QrEccLevel};

/// Fluent TSPL / TSPL2 command stream encoder.
#[derive(Debug, Clone, Default)]
pub struct TsplEncoder {
    buf: Vec<u8>,
}

impl TsplEncoder {
    /// Creates an empty TSPL2 encoder.
    pub fn new() -> Self {
        Self { buf: Vec::new() }
    }

    /// Sets label width and height in millimeters (`SIZE w mm, h mm`).
    pub fn size_mm(&mut self, width_mm: f64, height_mm: f64) -> &mut Self {
        let _ = write!(self.buf, "SIZE {width_mm:.1} mm, {height_mm:.1} mm\r\n");
        self
    }

    /// Sets label gap distance and offset in millimeters (`GAP g mm, o mm`).
    pub fn gap_mm(&mut self, gap_mm: f64, offset_mm: f64) -> &mut Self {
        let _ = write!(self.buf, "GAP {gap_mm:.1} mm, {offset_mm:.1} mm\r\n");
        self
    }

    /// Sets print density (`DENSITY 0..=15`).
    pub fn density(&mut self, level: u8) -> &mut Self {
        let _ = write!(self.buf, "DENSITY {}\r\n", level.min(15));
        self
    }

    /// Sets print direction and mirror flag (`DIRECTION dir,mirror`).
    pub fn direction(&mut self, dir: u8, mirror: u8) -> &mut Self {
        let _ = write!(self.buf, "DIRECTION {},{}\r\n", dir.min(1), mirror.min(1));
        self
    }

    /// Clears the image buffer (`CLS`).
    pub fn cls(&mut self) -> &mut Self {
        self.buf.extend_from_slice(b"CLS\r\n");
        self
    }

    /// Draws text at `(x, y)` in dots (`TEXT x,y,"font",rot,x_mul,y_mul,"content"`).
    #[allow(clippy::too_many_arguments)]
    pub fn text(
        &mut self,
        x: u32,
        y: u32,
        font: &str,
        rotation: u16,
        x_mul: u16,
        y_mul: u16,
        content: &str,
    ) -> &mut Self {
        let rot = normalize_tspl_rotation(rotation);
        let xm = x_mul.clamp(1, 10);
        let ym = y_mul.clamp(1, 10);
        let safe_font = escape_tspl_text_lossy(font);
        let safe_text = escape_tspl_text_lossy(content);
        let _ = write!(self.buf, "TEXT {x},{y},\"{safe_font}\",{rot},{xm},{ym},\"{safe_text}\"\r\n");
        self
    }

    /// Draws a 1D barcode (`BARCODE x,y,"type",height,readable,rot,narrow,wide,"data"`).
    #[allow(clippy::too_many_arguments)]
    pub fn barcode(
        &mut self,
        x: u32,
        y: u32,
        code_type: &str,
        height: u32,
        readable: bool,
        rotation: u16,
        narrow: u16,
        wide: u16,
        data: &str,
    ) -> Result<&mut Self, PrintError> {
        if data.is_empty() {
            return Err(PrintError::InvalidArgument("TSPL barcode data must not be empty".to_owned()));
        }
        if data.chars().any(char::is_control) {
            return Err(PrintError::InvalidArgument(
                "TSPL barcode data must not contain control characters".to_owned(),
            ));
        }
        let rot = normalize_tspl_rotation(rotation);
        let human = u8::from(readable);
        let n = narrow.max(1);
        let w = wide.max(n);
        let safe_type = escape_tspl_string(code_type)?;
        let safe_data = escape_tspl_string(data)?;
        let _ = write!(
            self.buf,
            "BARCODE {x},{y},\"{safe_type}\",{height},{human},{rot},{n},{w},\"{safe_data}\"\r\n"
        );
        Ok(self)
    }

    /// Draws a QR code (`QRCODE x,y,ECC,cell_width,A,rot,"data"`).
    pub fn qrcode(
        &mut self,
        x: u32,
        y: u32,
        ecc: QrEccLevel,
        cell_width: u16,
        rotation: u16,
        data: &str,
    ) -> Result<&mut Self, PrintError> {
        if data.is_empty() {
            return Err(PrintError::InvalidArgument("TSPL QR data must not be empty".to_owned()));
        }
        let rot = normalize_tspl_rotation(rotation);
        let cw = cell_width.clamp(1, 10);
        let safe_data = escape_tspl_string(data)?;
        let _ = write!(self.buf, "QRCODE {x},{y},{},{cw},A,{rot},\"{safe_data}\"\r\n", ecc.letter());
        Ok(self)
    }

    /// Draws a rectangular border (`BOX x,y,x_end,y_end,thickness`).
    pub fn box_rect(&mut self, x: u32, y: u32, x_end: u32, y_end: u32, thickness: u32) -> &mut Self {
        let _ = write!(self.buf, "BOX {x},{y},{x_end},{y_end},{}\r\n", thickness.max(1));
        self
    }

    /// Draws a solid black filled rectangle / line (`BAR x,y,width,height`).
    pub fn bar(&mut self, x: u32, y: u32, width: u32, height: u32) -> &mut Self {
        let _ = write!(self.buf, "BAR {x},{y},{width},{height}\r\n");
        self
    }

    /// Emits a raw monochrome bitmap (`BITMAP x,y,bytes_per_row,height,mode,<binary>`).
    ///
    /// TSPL2 `BITMAP` interprets bit `0` as black and bit `1` as white, so [`MonoBitmap`] bytes
    /// (where `1` is dark) are bitwise-inverted automatically.
    pub fn bitmap(&mut self, x: u32, y: u32, mode: u8, bitmap: &MonoBitmap) -> Result<&mut Self, PrintError> {
        bitmap.validate()?;
        let _ = write!(
            self.buf,
            "BITMAP {x},{y},{},{},{},",
            bitmap.bytes_per_row,
            bitmap.height,
            mode.min(2)
        );
        self.buf.reserve(bitmap.data.len() + 2);
        for &byte in &bitmap.data {
            self.buf.push(!byte);
        }
        self.buf.extend_from_slice(b"\r\n");
        Ok(self)
    }

    /// Triggers label printing (`PRINT sets,copies`).
    pub fn print(&mut self, sets: u32, copies: u32) -> &mut Self {
        let _ = write!(self.buf, "PRINT {},{}\r\n", sets.max(1), copies.max(1));
        self
    }

    /// Returns a read-only slice of the encoded TSPL2 bytes.
    pub fn as_bytes(&self) -> &[u8] {
        &self.buf
    }

    /// Consumes the encoder and returns the complete TSPL2 command stream.
    pub fn finish(self) -> Vec<u8> {
        self.buf
    }
}

fn normalize_tspl_rotation(rotation: u16) -> u16 {
    match rotation % 360 {
        90 => 90,
        180 => 180,
        270 => 270,
        _ => 0,
    }
}

fn escape_tspl_string(input: &str) -> Result<String, PrintError> {
    let mut out = String::with_capacity(input.len());
    for c in input.chars() {
        match c {
            '"' => out.push_str("\\[\"]"),
            '\r' => out.push_str("\\[R]"),
            '\n' => out.push_str("\\[L]"),
            c if c.is_control() => {
                return Err(PrintError::InvalidArgument(format!(
                    "TSPL string contains unsupported control character U+{:04X}",
                    c as u32
                )));
            },
            c => out.push(c),
        }
    }
    Ok(out)
}

fn escape_tspl_text_lossy(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for c in input.chars() {
        match c {
            '"' => out.push_str("\\[\"]"),
            c if !c.is_control() => out.push(c),
            _ => {},
        }
    }
    out
}

fn validate_tspl_positive_mm(value: f64, name: &str) -> Result<f64, PrintError> {
    if !value.is_finite() || value <= 0.0 || value > 10_000.0 {
        return Err(PrintError::InvalidArgument(format!(
            "TSPL {name} must be a finite positive number <= 10000 mm (got {value})"
        )));
    }
    Ok(value)
}

fn validate_tspl_nonneg_mm(value: f64, name: &str) -> Result<f64, PrintError> {
    if !value.is_finite() || value < 0.0 || value > 10_000.0 {
        return Err(PrintError::InvalidArgument(format!(
            "TSPL {name} must be a finite non-negative number <= 10000 mm (got {value})"
        )));
    }
    Ok(value)
}

/// Compiles a declarative [`LabelSpec`] into a TSPL2 byte stream.
pub fn encode_tspl(spec: &LabelSpec) -> Result<Vec<u8>, PrintError> {
    let dpi = f64::from(spec.dpi.unwrap_or(203).max(72));
    let width_mm = match spec.width_mm {
        Some(mm) => validate_tspl_positive_mm(mm, "width_mm")?,
        None => {
            let computed = spec
                .width_dots
                .map_or(100.0, |dots| (f64::from(dots) * 25.4) / dpi);
            validate_tspl_positive_mm(computed, "width_dots")?
        },
    };
    let height_mm = match spec.height_mm {
        Some(mm) => validate_tspl_positive_mm(mm, "height_mm")?,
        None => {
            let computed = spec
                .height_dots
                .map_or(60.0, |dots| (f64::from(dots) * 25.4) / dpi);
            validate_tspl_positive_mm(computed, "height_dots")?
        },
    };
    let gap_mm = validate_tspl_nonneg_mm(spec.gap_mm.unwrap_or(2.0), "gap_mm")?;
    let gap_offset_mm = validate_tspl_nonneg_mm(spec.gap_offset_mm.unwrap_or(0.0), "gap_offset_mm")?;

    let mut enc = TsplEncoder::new();
    enc.size_mm(width_mm, height_mm);
    enc.gap_mm(gap_mm, gap_offset_mm);
    if let Some(darkness) = spec.darkness {
        enc.density(darkness.clamp(0, 15) as u8);
    }
    enc.direction(spec.direction.unwrap_or(1).min(1) as u8, 0);
    enc.cls();

    for elem in &spec.elements {
        match elem {
            LabelElement::Text {
                x,
                y,
                text,
                font,
                rotation,
                x_mul,
                y_mul,
                ..
            } => {
                enc.text(
                    *x,
                    *y,
                    font.as_deref().unwrap_or("3"),
                    rotation.unwrap_or(0),
                    x_mul.unwrap_or(1),
                    y_mul.unwrap_or(1),
                    text,
                );
            },
            LabelElement::Barcode {
                x,
                y,
                data,
                code_type,
                height,
                module_width,
                show_text,
                rotation,
            } => {
                let narrow = module_width.unwrap_or(2);
                enc.barcode(
                    *x,
                    *y,
                    code_type.as_deref().unwrap_or("128"),
                    height.unwrap_or(80).max(10),
                    show_text.unwrap_or(true),
                    rotation.unwrap_or(0),
                    narrow,
                    narrow.saturating_mul(2),
                    data,
                )?;
            },
            LabelElement::Qr {
                x,
                y,
                data,
                size,
                ecc,
                rotation,
            } => {
                enc.qrcode(
                    *x,
                    *y,
                    ecc.unwrap_or(QrEccLevel::Medium),
                    size.unwrap_or(5),
                    rotation.unwrap_or(0),
                    data,
                )?;
            },
            LabelElement::Box {
                x,
                y,
                width,
                height,
                thickness,
                ..
            } => {
                enc.box_rect(
                    *x,
                    *y,
                    x.saturating_add(*width),
                    y.saturating_add(*height),
                    thickness.unwrap_or(2),
                );
            },
            LabelElement::Line { x, y, width, height } => {
                enc.bar(*x, *y, *width, *height);
            },
            LabelElement::Bitmap { x, y, bitmap } => {
                enc.bitmap(*x, *y, 0, bitmap)?;
            },
        }
    }

    enc.print(1, spec.copies.unwrap_or(1));
    Ok(enc.finish())
}
