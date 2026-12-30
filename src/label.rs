//! Shared declarative label specification used by ZPL II and TSPL2 encoders.

#[cfg(feature = "nsh")]
use nsh_core::element::JsObject;
use serde::{Deserialize, Serialize};

use crate::raster::{MonoBitmap, QrEccLevel};

/// Declarative thermal shipping/barcode label specification compiled to ZPL II or TSPL2.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "nsh", derive(JsObject))]
pub struct LabelSpec {
    /// Label width in printer dots (used by ZPL `^PW`; computed from `width_mm * dpi / 25.4` when omitted).
    pub width_dots: Option<u32>,
    /// Label height/length in printer dots (used by ZPL `^LL`; computed from `height_mm * dpi / 25.4` when omitted).
    pub height_dots: Option<u32>,
    /// Label width in millimeters (used by TSPL `SIZE`; defaults to `100.0`).
    pub width_mm: Option<f64>,
    /// Label height in millimeters (used by TSPL `SIZE`; defaults to `60.0`).
    pub height_mm: Option<f64>,
    /// Inter-label gap in millimeters (used by TSPL `GAP`; defaults to `2.0`).
    pub gap_mm: Option<f64>,
    /// Gap offset in millimeters (used by TSPL `GAP`; defaults to `0.0`).
    pub gap_offset_mm: Option<f64>,
    /// Printer resolution in DPI (defaults to `203`).
    pub dpi: Option<u32>,
    /// Print darkness/density (ZPL `^MD` `-30..=30`, TSPL `DENSITY` `0..=15`).
    pub darkness: Option<i32>,
    /// TSPL print direction (`0` or `1`, defaults to `1`).
    pub direction: Option<u16>,
    /// Number of label copies to print (defaults to `1`).
    pub copies: Option<u32>,
    /// Ordered label drawing elements.
    pub elements: Vec<LabelElement>,
}

/// Single visual element in a [`LabelSpec`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
#[cfg_attr(feature = "nsh", derive(JsObject))]
#[cfg_attr(feature = "nsh", prop(tag = "kind"))]
pub enum LabelElement {
    /// Text element positioned at `(x, y)` in dots.
    Text {
        /// Horizontal origin in dots.
        x: u32,
        /// Vertical origin in dots.
        y: u32,
        /// Printable text string.
        text: String,
        /// Font height in dots (ZPL `^A0`, defaults to `32`).
        font_height: Option<u32>,
        /// Font width in dots (ZPL `^A0`, defaults to `font_height`).
        font_width: Option<u32>,
        /// TSPL font identifier (e.g. `"3"`, `"4"`, `"TSS24.BF2"`, defaults to `"3"`).
        font: Option<String>,
        /// Clockwise rotation in degrees (`0`, `90`, `180`, `270`).
        rotation: Option<u16>,
        /// TSPL horizontal multiplier (`1..=10`, defaults to `1`).
        x_mul: Option<u16>,
        /// TSPL vertical multiplier (`1..=10`, defaults to `1`).
        y_mul: Option<u16>,
    },
    /// 1D barcode element (Code 128 by default).
    Barcode {
        /// Horizontal origin in dots.
        x: u32,
        /// Vertical origin in dots.
        y: u32,
        /// Encoded barcode data.
        data: String,
        /// Symbology name for TSPL (defaults to `"128"`).
        code_type: Option<String>,
        /// Barcode height in dots (defaults to `80`).
        height: Option<u32>,
        /// Narrow bar module width in dots (defaults to `2`).
        module_width: Option<u16>,
        /// Whether to print human-readable text beneath the barcode (defaults to `true`).
        show_text: Option<bool>,
        /// Clockwise rotation in degrees (`0`, `90`, `180`, `270`).
        rotation: Option<u16>,
    },
    /// 2D QR code element.
    Qr {
        /// Horizontal origin in dots.
        x: u32,
        /// Vertical origin in dots.
        y: u32,
        /// QR payload string.
        data: String,
        /// Cell magnification factor (`1..=10`, defaults to `5`).
        size: Option<u16>,
        /// Error correction level (defaults to `medium`).
        ecc: Option<QrEccLevel>,
        /// Clockwise rotation in degrees (`0`, `90`, `180`, `270`).
        rotation: Option<u16>,
    },
    /// Rectangular box outline.
    Box {
        /// Left coordinate in dots.
        x: u32,
        /// Top coordinate in dots.
        y: u32,
        /// Box width in dots.
        width: u32,
        /// Box height in dots.
        height: u32,
        /// Border line thickness in dots (defaults to `2`).
        thickness: Option<u32>,
        /// Corner rounding for ZPL `^GB` (`0..=8`, defaults to `0`).
        rounding: Option<u16>,
    },
    /// Solid horizontal or vertical rule / filled bar.
    Line {
        /// Left coordinate in dots.
        x: u32,
        /// Top coordinate in dots.
        y: u32,
        /// Width in dots.
        width: u32,
        /// Height in dots.
        height: u32,
    },
    /// Packed 1-bit monochrome graphic bitmap.
    Bitmap {
        /// Horizontal origin in dots.
        x: u32,
        /// Vertical origin in dots.
        y: u32,
        /// Packed 1-bit monochrome bitmap.
        bitmap: MonoBitmap,
    },
}
