//! Pure-Rust ESC/POS thermal receipt protocol encoder and declarative receipt builder.

#[cfg(feature = "nsh")]
use nsh_core::element::{JsObject, PropEnum};
use serde::{Deserialize, Serialize};

use crate::error::PrintError;
use crate::raster::{MonoBitmap, QrEccLevel, rasterize_qr};

const MAX_RECEIPT_COLUMNS: usize = 256;
const MAX_ESCPOS_OUTPUT_BYTES: usize = 16 * 1024 * 1024;

fn validate_escpos_text(s: &str, field: &str) -> Result<(), PrintError> {
    if s.bytes().any(|b| matches!(b, 0x00 | 0x10 | 0x1B | 0x1C | 0x1D)) {
        return Err(PrintError::InvalidArgument(format!(
            "ESC/POS {field} must not contain raw command control bytes (NUL, DLE, ESC, FS, GS)"
        )));
    }
    Ok(())
}

fn qr_v40_max_capacity(data: &str, ecc: QrEccLevel) -> usize {
    let bytes = data.as_bytes();
    if bytes.iter().all(u8::is_ascii_digit) {
        match ecc {
            QrEccLevel::Low => 7089,
            QrEccLevel::Medium => 5596,
            QrEccLevel::Quartile => 3993,
            QrEccLevel::High => 3057,
        }
    } else if bytes.iter().all(|&b| {
        b.is_ascii_digit()
            || b.is_ascii_uppercase()
            || matches!(b, b' ' | b'$' | b'%' | b'*' | b'+' | b'-' | b'.' | b'/' | b':')
    }) {
        match ecc {
            QrEccLevel::Low => 4296,
            QrEccLevel::Medium => 3391,
            QrEccLevel::Quartile => 2420,
            QrEccLevel::High => 1852,
        }
    } else {
        match ecc {
            QrEccLevel::Low => 2953,
            QrEccLevel::Medium => 2331,
            QrEccLevel::Quartile => 1663,
            QrEccLevel::High => 1273,
        }
    }
}

/// Horizontal text and graphic alignment in ESC/POS (`ESC a n`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "nsh", derive(PropEnum))]
pub enum TextAlign {
    /// Left alignment (`ESC a 0`).
    #[default]
    Left,
    /// Center alignment (`ESC a 1`).
    Center,
    /// Right alignment (`ESC a 2`).
    Right,
}

impl TextAlign {
    fn escpos_code(self) -> u8 {
        match self {
            Self::Left => 0,
            Self::Center => 1,
            Self::Right => 2,
        }
    }
}

/// Built-in ESC/POS font selection (`ESC M n`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "nsh", derive(PropEnum))]
pub enum EscPosFont {
    /// Standard 12x24 Font A (`ESC M 0`).
    #[default]
    FontA,
    /// Compact 9x17 Font B (`ESC M 1`).
    FontB,
}

impl EscPosFont {
    fn escpos_code(self) -> u8 {
        match self {
            Self::FontA => 0,
            Self::FontB => 1,
        }
    }
}

/// 1D barcode symbologies supported by ESC/POS `GS k`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "nsh", derive(PropEnum))]
pub enum BarcodeType {
    /// Code 128 (`GS k 73 n ...`).
    #[default]
    Code128,
    /// EAN-13 (`GS k 67 n ...`, 12 or 13 ASCII digits).
    Ean13,
    /// UPC-A (`GS k 65 n ...`, 11 or 12 ASCII digits).
    UpcA,
    /// Code 39 (`GS k 69 n ...`).
    Code39,
}

/// Human-readable interpretation (HRI) text position for 1D barcodes (`GS H n`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "nsh", derive(PropEnum))]
pub enum BarcodeHri {
    /// Do not print HRI text (`0`).
    None,
    /// Print HRI text above barcode (`1`).
    Above,
    /// Print HRI text below barcode (`2`).
    #[default]
    Below,
    /// Print HRI text both above and below barcode (`3`).
    Both,
}

impl BarcodeHri {
    fn escpos_code(self) -> u8 {
        match self {
            Self::None => 0,
            Self::Above => 1,
            Self::Below => 2,
            Self::Both => 3,
        }
    }
}

/// Paper cut mode for ESC/POS `GS V`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "nsh", derive(PropEnum))]
pub enum CutMode {
    /// Full cut (`GS V 0`).
    Full,
    /// Partial cut (`GS V 1`).
    #[default]
    Partial,
    /// Feed paper by `feed_lines` dots/units then partial cut (`GS V 66 n`).
    FeedAndPartial,
}

/// Fluent ESC/POS command stream encoder.
#[derive(Debug, Clone, Default)]
pub struct EscPosEncoder {
    buf: Vec<u8>,
}

impl EscPosEncoder {
    /// Creates an empty ESC/POS encoder without emitting `ESC @`.
    pub fn new() -> Self {
        Self { buf: Vec::new() }
    }

    /// Creates an ESC/POS encoder initialized with `ESC @`.
    pub fn initialized() -> Self {
        let mut enc = Self::new();
        enc.init();
        enc
    }

    /// Emits `ESC @` (initialize printer and clear print buffer).
    pub fn init(&mut self) -> &mut Self {
        self.buf.extend_from_slice(&[0x1B, 0x40]);
        self
    }

    /// Selects the character code table (`ESC t n`).
    pub fn code_page(&mut self, table: u8) -> &mut Self {
        self.buf.extend_from_slice(&[0x1B, 0x74, table]);
        self
    }

    /// Sets horizontal alignment (`ESC a n`).
    pub fn align(&mut self, align: TextAlign) -> &mut Self {
        self.buf.extend_from_slice(&[0x1B, 0x61, align.escpos_code()]);
        self
    }

    /// Enables or disables bold / emphasized mode (`ESC E n`).
    pub fn bold(&mut self, enabled: bool) -> &mut Self {
        self.buf.extend_from_slice(&[0x1B, 0x45, u8::from(enabled)]);
        self
    }

    /// Sets underline thickness (`ESC - n`: `0` = off, `1` = 1-dot, `2` = 2-dot).
    pub fn underline(&mut self, mode: u8) -> &mut Self {
        self.buf.extend_from_slice(&[0x1B, 0x2D, mode.min(2)]);
        self
    }

    /// Enables or disables white-on-black reverse printing (`GS B n`).
    pub fn invert(&mut self, enabled: bool) -> &mut Self {
        self.buf.extend_from_slice(&[0x1D, 0x42, u8::from(enabled)]);
        self
    }

    /// Selects Font A or Font B (`ESC M n`).
    pub fn font(&mut self, font: EscPosFont) -> &mut Self {
        self.buf.extend_from_slice(&[0x1B, 0x4D, font.escpos_code()]);
        self
    }

    /// Sets character width and height multipliers (`GS ! n`, each clamped to `1..=8`).
    pub fn text_size(&mut self, width_mult: u8, height_mult: u8) -> &mut Self {
        let w = width_mult.clamp(1, 8) - 1;
        let h = height_mult.clamp(1, 8) - 1;
        self.buf.extend_from_slice(&[0x1D, 0x21, (w << 4) | h]);
        self
    }

    /// Appends UTF-8 text bytes without a trailing newline.
    pub fn text(&mut self, s: &str) -> &mut Self {
        self.buf.extend_from_slice(s.as_bytes());
        self
    }

    /// Appends a line of text followed by `LF` (`0x0A`).
    pub fn line(&mut self, s: &str) -> &mut Self {
        self.buf.extend_from_slice(s.as_bytes());
        self.buf.push(0x0A);
        self
    }

    /// Formats a two-column receipt row (`left` left-aligned, `right` right-aligned) within `width` columns.
    pub fn columns(&mut self, left: &str, right: &str, width: usize) -> &mut Self {
        let formatted = format_columns_row(left, right, width);
        self.line(&formatted)
    }

    /// Emits a horizontal divider line made of `ch` repeated `width` times (clamped to `1..=256`).
    pub fn divider(&mut self, ch: char, width: usize) -> &mut Self {
        let cols = width.clamp(1, MAX_RECEIPT_COLUMNS);
        let row: String = std::iter::repeat_n(ch, cols).collect();
        self.line(&row)
    }

    /// Advances paper by `lines` lines (`ESC d n`).
    pub fn feed(&mut self, lines: u8) -> &mut Self {
        self.buf.extend_from_slice(&[0x1B, 0x64, lines]);
        self
    }

    /// Emits a 1D barcode using `GS h`, `GS w`, `GS H`, and `GS k`.
    pub fn barcode(
        &mut self,
        barcode_type: BarcodeType,
        data: &str,
        height: u8,
        module_width: u8,
        hri: BarcodeHri,
    ) -> Result<&mut Self, PrintError> {
        if data.is_empty() {
            return Err(PrintError::InvalidArgument("barcode data must not be empty".to_owned()));
        }

        let (m, payload) = match barcode_type {
            BarcodeType::Code128 => {
                if !data.is_ascii() {
                    return Err(PrintError::InvalidArgument(
                        "CODE128 payload must contain ASCII characters only".to_owned(),
                    ));
                }
                // Default to Code B subset (`{B`) if caller did not supply an explicit subset prefix.
                // Escape literal `{` as `{{` in automatic Code B mode so Epson firmware does not treat
                // it as a subset/control escape introducer.
                let bytes = if data.starts_with("{A") || data.starts_with("{B") || data.starts_with("{C") {
                    if data.len() <= 2 {
                        return Err(PrintError::InvalidArgument(
                            "CODE128 payload with subset prefix must contain data after the prefix"
                                .to_owned(),
                        ));
                    }
                    data.as_bytes().to_vec()
                } else {
                    let mut v = Vec::with_capacity(data.len() + 2);
                    v.extend_from_slice(b"{B");
                    for &b in data.as_bytes() {
                        if b < 0x20 || b == 0x7F {
                            return Err(PrintError::InvalidArgument(
                                "CODE128 Code B payload must contain printable ASCII characters (0x20..=0x7E)"
                                    .to_owned(),
                            ));
                        }
                        if b == b'{' {
                            v.extend_from_slice(b"{{");
                        } else {
                            v.push(b);
                        }
                    }
                    v
                };
                if bytes.len() > 255 {
                    return Err(PrintError::InvalidArgument("CODE128 payload exceeds 255 bytes".to_owned()));
                }
                (73u8, bytes)
            },
            BarcodeType::Ean13 => {
                if !((data.len() == 12 || data.len() == 13) && data.bytes().all(|b| b.is_ascii_digit())) {
                    return Err(PrintError::InvalidArgument(
                        "EAN13 barcode requires 12 or 13 ASCII digits".to_owned(),
                    ));
                }
                (67u8, data.as_bytes().to_vec())
            },
            BarcodeType::UpcA => {
                if !((data.len() == 11 || data.len() == 12) && data.bytes().all(|b| b.is_ascii_digit())) {
                    return Err(PrintError::InvalidArgument(
                        "UPCA barcode requires 11 or 12 ASCII digits".to_owned(),
                    ));
                }
                (65u8, data.as_bytes().to_vec())
            },
            BarcodeType::Code39 => {
                if data.len() > 255 {
                    return Err(PrintError::InvalidArgument("CODE39 payload exceeds 255 bytes".to_owned()));
                }
                if !data.bytes().all(|b| {
                    b.is_ascii_digit()
                        || b.is_ascii_uppercase()
                        || matches!(b, b' ' | b'$' | b'%' | b'*' | b'+' | b'-' | b'.' | b'/')
                }) {
                    return Err(PrintError::InvalidArgument(
                        "CODE39 payload contains unsupported characters (allowed: 0-9, A-Z, space, $%*+-./)"
                            .to_owned(),
                    ));
                }
                (69u8, data.as_bytes().to_vec())
            },
        };

        self.buf.extend_from_slice(&[0x1D, 0x68, height.max(1)]);
        self.buf
            .extend_from_slice(&[0x1D, 0x77, module_width.clamp(2, 6)]);
        self.buf.extend_from_slice(&[0x1D, 0x48, hri.escpos_code()]);
        self.buf.extend_from_slice(&[0x1D, 0x6B, m, payload.len() as u8]);
        self.buf.extend_from_slice(&payload);
        Ok(self)
    }

    /// Emits a native ESC/POS QR code using `GS ( k` (Model 2, Functions 165/167/169/180/181).
    pub fn qr_native(
        &mut self,
        data: &str,
        module_size: u8,
        ecc: QrEccLevel,
    ) -> Result<&mut Self, PrintError> {
        if data.is_empty() {
            return Err(PrintError::InvalidArgument("QR code data must not be empty".to_owned()));
        }
        let max_cap = qr_v40_max_capacity(data, ecc);
        if data.len() > max_cap {
            return Err(PrintError::InvalidArgument(format!(
                "QR payload length ({} bytes) exceeds QR Model 2 capacity ({max_cap} bytes) for ECC {:?}",
                data.len(),
                ecc
            )));
        }
        let store_len = data
            .len()
            .checked_add(3)
            .ok_or_else(|| PrintError::InvalidArgument("QR payload length overflow".to_owned()))?;
        if store_len > 7092 {
            return Err(PrintError::InvalidArgument(
                "QR payload exceeds ESC/POS GS ( k maximum length (7089 bytes)".to_owned(),
            ));
        }
        let pl = (store_len & 0xFF) as u8;
        let ph = ((store_len >> 8) & 0xFF) as u8;

        // Function 165: Select QR Model 2
        self.buf
            .extend_from_slice(&[0x1D, 0x28, 0x6B, 4, 0, 49, 65, 50, 0]);
        // Function 167: Set module size (1..=16)
        self.buf
            .extend_from_slice(&[0x1D, 0x28, 0x6B, 3, 0, 49, 67, module_size.clamp(1, 16)]);
        // Function 169: Set error correction level (48..=51)
        self.buf
            .extend_from_slice(&[0x1D, 0x28, 0x6B, 3, 0, 49, 69, ecc.escpos_code()]);
        // Function 180: Store data in symbol storage area
        self.buf
            .extend_from_slice(&[0x1D, 0x28, 0x6B, pl, ph, 49, 80, 48]);
        self.buf.extend_from_slice(data.as_bytes());
        // Function 181: Print symbol
        self.buf.extend_from_slice(&[0x1D, 0x28, 0x6B, 3, 0, 49, 81, 48]);
        Ok(self)
    }

    /// Rasterizes a QR code in pure Rust and emits it as a `GS v 0` raster bitmap.
    ///
    /// Useful for printers whose firmware lacks native `GS ( k` QR support.
    pub fn qr_raster(
        &mut self,
        data: &str,
        module_size: u16,
        quiet_zone: u16,
        ecc: QrEccLevel,
    ) -> Result<&mut Self, PrintError> {
        let bmp = rasterize_qr(data, module_size, quiet_zone, ecc)?;
        self.raster_bitmap(&bmp)
    }

    /// Emits a packed 1-bit monochrome bitmap using `GS v 0` (`0x1D 0x76 0x30`).
    pub fn raster_bitmap(&mut self, bitmap: &MonoBitmap) -> Result<&mut Self, PrintError> {
        bitmap.validate()?;
        if bitmap.bytes_per_row > u16::MAX as u32 || bitmap.height > u16::MAX as u32 {
            return Err(PrintError::InvalidArgument(
                "bitmap dimensions exceed GS v 0 16-bit header limits".to_owned(),
            ));
        }
        let xl = (bitmap.bytes_per_row & 0xFF) as u8;
        let xh = ((bitmap.bytes_per_row >> 8) & 0xFF) as u8;
        let yl = (bitmap.height & 0xFF) as u8;
        let yh = ((bitmap.height >> 8) & 0xFF) as u8;

        self.buf
            .extend_from_slice(&[0x1D, 0x76, 0x30, 0x00, xl, xh, yl, yh]);
        self.buf.extend_from_slice(&bitmap.data);
        Ok(self)
    }

    /// Triggers a cash drawer pulse (`ESC p m t1 t2`).
    pub fn cash_drawer(&mut self, pin: u8, on_time: u8, off_time: u8) -> &mut Self {
        self.buf
            .extend_from_slice(&[0x1B, 0x70, pin.min(1), on_time, off_time]);
        self
    }

    /// Emits a paper cut command (`GS V`).
    pub fn cut(&mut self, mode: CutMode, feed_lines: u8) -> &mut Self {
        match mode {
            CutMode::Full => self.buf.extend_from_slice(&[0x1D, 0x56, 0x00]),
            CutMode::Partial => self.buf.extend_from_slice(&[0x1D, 0x56, 0x01]),
            CutMode::FeedAndPartial => self.buf.extend_from_slice(&[0x1D, 0x56, 0x42, feed_lines]),
        }
        self
    }

    /// Appends arbitrary raw bytes to the ESC/POS stream.
    pub fn raw(&mut self, bytes: &[u8]) -> &mut Self {
        self.buf.extend_from_slice(bytes);
        self
    }

    /// Returns a read-only view of the encoded bytes so far.
    pub fn as_bytes(&self) -> &[u8] {
        &self.buf
    }

    /// Consumes the encoder and returns the encoded ESC/POS byte stream.
    pub fn finish(self) -> Vec<u8> {
        self.buf
    }
}

/// Formats a two-column row with `left` and `right` separated by at least one space where possible.
pub fn format_columns_row(left: &str, right: &str, width: usize) -> String {
    let cols = width.clamp(2, MAX_RECEIPT_COLUMNS);
    let left_chars: Vec<char> = left.chars().take(cols).collect();
    let right_chars: Vec<char> = right.chars().take(cols).collect();

    if left_chars.len() + 1 + right_chars.len() <= cols {
        let gap = cols - left_chars.len() - right_chars.len();
        let mut out = String::with_capacity(cols);
        for c in left_chars {
            out.push(c);
        }
        for _ in 0..gap {
            out.push(' ');
        }
        for c in right_chars {
            out.push(c);
        }
        return out;
    }

    if right_chars.len() >= cols {
        return right_chars.into_iter().take(cols).collect();
    }

    let max_left = cols.saturating_sub(right_chars.len() + 1);
    let mut out: String = left_chars.into_iter().take(max_left).collect();
    if out.chars().count() < cols - right_chars.len() {
        out.push(' ');
    }
    for c in right_chars {
        out.push(c);
    }
    out
}

/// Declarative ESC/POS receipt specification.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "nsh", derive(JsObject))]
pub struct ReceiptSpec {
    /// Whether to emit `ESC @` at the beginning (defaults to `true`).
    pub initialize: Option<bool>,
    /// Optional ESC/POS code page number (`ESC t n`, `0..=255`).
    pub code_page: Option<u16>,
    /// Default character column width for `columns` and `divider` ops (defaults to `42`).
    pub columns: Option<u32>,
    /// Ordered receipt operations.
    pub ops: Vec<ReceiptOp>,
}

/// Single declarative operation in a [`ReceiptSpec`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
#[cfg_attr(feature = "nsh", derive(JsObject))]
#[cfg_attr(feature = "nsh", prop(tag = "kind"))]
pub enum ReceiptOp {
    /// Styled text block or line.
    Text {
        /// Text content.
        text: String,
        /// Optional horizontal alignment.
        align: Option<TextAlign>,
        /// Bold/emphasized style.
        bold: Option<bool>,
        /// Underline thickness (`0`, `1`, or `2`).
        underline: Option<u16>,
        /// Inverted white-on-black text.
        invert: Option<bool>,
        /// Double character width (`2x`).
        double_width: Option<bool>,
        /// Double character height (`2x`).
        double_height: Option<bool>,
        /// Built-in font selection (`fontA` or `fontB`).
        font: Option<EscPosFont>,
        /// Append newline after text (defaults to `true`).
        newline: Option<bool>,
    },
    /// Two-column key/value or item/price row.
    Columns {
        /// Left-aligned text.
        left: String,
        /// Right-aligned text.
        right: String,
        /// Optional column width override.
        width: Option<u32>,
        /// Optional bold styling for the row.
        bold: Option<bool>,
    },
    /// Horizontal divider row.
    Divider {
        /// Single-character fill token (defaults to `"-"`).
        char: Option<String>,
        /// Optional column width override.
        width: Option<u32>,
    },
    /// Paper line feed (`ESC d n`).
    Feed {
        /// Number of lines to advance (defaults to `1`).
        lines: Option<u16>,
    },
    /// 1D barcode (`GS k`).
    Barcode {
        /// Barcode symbology.
        barcode_type: BarcodeType,
        /// Encoded payload string.
        data: String,
        /// Barcode height in dots (defaults to `64`).
        height: Option<u16>,
        /// Narrow module width (`2..=6`, defaults to `2`).
        module_width: Option<u16>,
        /// HRI text placement (defaults to `below`).
        hri: Option<BarcodeHri>,
        /// Optional alignment override.
        align: Option<TextAlign>,
    },
    /// QR code (native `GS ( k` or pure-Rust raster `GS v 0`).
    Qr {
        /// QR payload text or URL.
        data: String,
        /// Module size in dots (defaults to `6`).
        module_size: Option<u16>,
        /// Error correction level (defaults to `medium`).
        ecc: Option<QrEccLevel>,
        /// Optional alignment override (defaults to `center`).
        align: Option<TextAlign>,
        /// When `true`, rasterize in pure Rust and emit `GS v 0` instead of `GS ( k`.
        raster: Option<bool>,
        /// Quiet zone in modules when `raster` is `true` (defaults to `2`).
        quiet_zone: Option<u16>,
    },
    /// Packed 1-bit monochrome raster bitmap (`GS v 0`).
    Bitmap {
        /// Packed monochrome bitmap.
        bitmap: MonoBitmap,
        /// Optional alignment override.
        align: Option<TextAlign>,
    },
    /// Cash drawer kick pulse (`ESC p`).
    CashDrawer {
        /// Drawer pin (`0` or `1`, defaults to `0`).
        pin: Option<u16>,
        /// Pulse ON time in 2ms units (defaults to `25`).
        on_time: Option<u16>,
        /// Pulse OFF time in 2ms units (defaults to `250`).
        off_time: Option<u16>,
    },
    /// Paper cut command (`GS V`).
    Cut {
        /// Cut mode (defaults to `partial`).
        mode: Option<CutMode>,
        /// Feed units for `feedAndPartial` (defaults to `3`).
        feed_lines: Option<u16>,
    },
    /// Raw pass-through ESC/POS bytes.
    Raw {
        /// Raw bytes appended directly to the output buffer.
        data: Vec<u8>,
    },
}

fn ensure_output_budget(current_len: usize, incoming_len: usize) -> Result<(), PrintError> {
    if current_len.saturating_add(incoming_len) > MAX_ESCPOS_OUTPUT_BYTES {
        return Err(PrintError::InvalidArgument(format!(
            "encoded ESC/POS output exceeds maximum allowed size ({MAX_ESCPOS_OUTPUT_BYTES} bytes)"
        )));
    }
    Ok(())
}

/// Encodes a declarative [`ReceiptSpec`] into an ESC/POS byte stream.
pub fn encode_escpos(spec: &ReceiptSpec) -> Result<Vec<u8>, PrintError> {
    let mut enc = EscPosEncoder::new();
    if spec.initialize.unwrap_or(true) {
        enc.init();
    }
    if let Some(cp) = spec.code_page {
        if cp > 255 {
            return Err(PrintError::InvalidArgument(format!(
                "ESC/POS code_page must be 0..=255 (got {cp})"
            )));
        }
        enc.code_page(cp as u8);
    }

    let raw_default_cols = spec.columns.unwrap_or(42);
    if raw_default_cols == 0 || raw_default_cols as usize > MAX_RECEIPT_COLUMNS {
        return Err(PrintError::InvalidArgument(format!(
            "ESC/POS columns must be between 1 and {MAX_RECEIPT_COLUMNS} (got {raw_default_cols})"
        )));
    }
    let default_cols = (raw_default_cols as usize).max(4);

    for op in &spec.ops {
        match op {
            ReceiptOp::Text {
                text,
                align,
                bold,
                underline,
                invert,
                double_width,
                double_height,
                font,
                newline,
            } => {
                validate_escpos_text(text, "text")?;
                ensure_output_budget(enc.as_bytes().len(), text.len().saturating_add(32))?;
                enc.align(align.unwrap_or(TextAlign::Left));
                enc.font(font.unwrap_or(EscPosFont::FontA));
                enc.bold(bold.unwrap_or(false));
                enc.underline(underline.unwrap_or(0).min(2) as u8);
                enc.invert(invert.unwrap_or(false));
                enc.text_size(
                    if double_width.unwrap_or(false) { 2 } else { 1 },
                    if double_height.unwrap_or(false) { 2 } else { 1 },
                );
                if newline.unwrap_or(true) {
                    enc.line(text);
                } else {
                    enc.text(text);
                }
                // Reset transient inline styles after each text op.
                enc.text_size(1, 1);
                enc.bold(false);
                enc.underline(0);
                enc.invert(false);
            },
            ReceiptOp::Columns {
                left,
                right,
                width,
                bold,
            } => {
                validate_escpos_text(left, "columns.left")?;
                validate_escpos_text(right, "columns.right")?;
                let cols = match width {
                    Some(w) if *w == 0 || (*w as usize) > MAX_RECEIPT_COLUMNS => {
                        return Err(PrintError::InvalidArgument(format!(
                            "ESC/POS columns width must be between 1 and {MAX_RECEIPT_COLUMNS} (got {w})"
                        )));
                    },
                    Some(w) => *w as usize,
                    None => default_cols,
                };
                enc.align(TextAlign::Left);
                enc.bold(bold.unwrap_or(false));
                enc.columns(left, right, cols);
                enc.bold(false);
            },
            ReceiptOp::Divider { char: fill, width } => {
                let ch = fill.as_deref().and_then(|s| s.chars().next()).unwrap_or('-');
                if matches!(ch as u32, 0x00 | 0x10 | 0x1B | 0x1C | 0x1D) {
                    return Err(PrintError::InvalidArgument(
                        "ESC/POS divider character must not be a raw command control byte".to_owned(),
                    ));
                }
                let cols = match width {
                    Some(w) if *w == 0 || (*w as usize) > MAX_RECEIPT_COLUMNS => {
                        return Err(PrintError::InvalidArgument(format!(
                            "ESC/POS divider width must be between 1 and {MAX_RECEIPT_COLUMNS} (got {w})"
                        )));
                    },
                    Some(w) => *w as usize,
                    None => default_cols,
                };
                enc.align(TextAlign::Left);
                enc.divider(ch, cols);
            },
            ReceiptOp::Feed { lines } => {
                enc.feed(lines.unwrap_or(1).min(255) as u8);
            },
            ReceiptOp::Barcode {
                barcode_type,
                data,
                height,
                module_width,
                hri,
                align,
            } => {
                enc.align(align.unwrap_or(TextAlign::Center));
                enc.barcode(
                    *barcode_type,
                    data,
                    height.unwrap_or(64).clamp(1, 255) as u8,
                    module_width.unwrap_or(2).clamp(2, 6) as u8,
                    hri.unwrap_or(BarcodeHri::Below),
                )?;
                enc.line("");
            },
            ReceiptOp::Qr {
                data,
                module_size,
                ecc,
                align,
                raster,
                quiet_zone,
            } => {
                enc.align(align.unwrap_or(TextAlign::Center));
                let ecc_level = ecc.unwrap_or(QrEccLevel::Medium);
                if raster.unwrap_or(false) {
                    enc.qr_raster(data, module_size.unwrap_or(4), quiet_zone.unwrap_or(2), ecc_level)?;
                } else {
                    enc.qr_native(data, module_size.unwrap_or(6).clamp(1, 16) as u8, ecc_level)?;
                }
                enc.line("");
            },
            ReceiptOp::Bitmap { bitmap, align } => {
                ensure_output_budget(enc.as_bytes().len(), bitmap.data.len().saturating_add(16))?;
                enc.align(align.unwrap_or(TextAlign::Center));
                enc.raster_bitmap(bitmap)?;
                enc.line("");
            },
            ReceiptOp::CashDrawer {
                pin,
                on_time,
                off_time,
            } => {
                enc.cash_drawer(
                    pin.unwrap_or(0).min(1) as u8,
                    on_time.unwrap_or(25).min(255) as u8,
                    off_time.unwrap_or(250).min(255) as u8,
                );
            },
            ReceiptOp::Cut { mode, feed_lines } => {
                enc.cut(mode.unwrap_or(CutMode::Partial), feed_lines.unwrap_or(3).min(255) as u8);
            },
            ReceiptOp::Raw { data } => {
                ensure_output_budget(enc.as_bytes().len(), data.len())?;
                enc.raw(data);
            },
        }
        if enc.as_bytes().len() > MAX_ESCPOS_OUTPUT_BYTES {
            return Err(PrintError::InvalidArgument(format!(
                "encoded ESC/POS output exceeds maximum allowed size ({MAX_ESCPOS_OUTPUT_BYTES} bytes)"
            )));
        }
    }

    Ok(enc.finish())
}
