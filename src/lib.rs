//! Pure-Rust printer discovery, IPP 1.1/2.0 wire protocol & client, raw TCP 9100 transport,
//! and ESC/POS, ZPL II, TSPL2, and 1-bit bitmap/QR thermal printing engine.
//!
//! By default (`default = []`), `libprint` has zero dependency on Native Shell (`nsh-core`).
//! Enable the optional `nsh` feature to derive `JsObject` / `PropEnum` bindings on data types.

#![deny(missing_docs)]
#![deny(unsafe_op_in_unsafe_fn)]
#![cfg_attr(not(windows), forbid(unsafe_code))]

pub mod error;
pub mod escpos;
pub mod ipp;
pub mod label;
pub mod platform;
pub mod raster;
pub mod tcp;
pub mod tspl;
pub mod types;
pub mod zpl;

pub use error::PrintError;
pub use escpos::{
    BarcodeHri, BarcodeType, CutMode, EscPosEncoder, EscPosFont, ReceiptOp, ReceiptSpec, TextAlign,
    encode_escpos, format_columns_row,
};
pub use ipp::{
    DEFAULT_IPP_PORT, DEFAULT_IPP_TIMEOUT_MS, IPP_V1_1, IPP_V2_0, IppAttribute, IppAttributeGroup,
    IppEndpoint, IppRequest, IppResponse, IppValue, OP_CANCEL_JOB, OP_CUPS_GET_DEFAULT, OP_CUPS_GET_PRINTERS,
    OP_GET_JOB_ATTRIBUTES, OP_GET_JOBS, OP_GET_PRINTER_ATTRIBUTES, OP_PRINT_JOB, OP_VALIDATE_JOB,
    decode_request, decode_response, encode_request, encode_response, execute_ipp_request, ipp_cancel_job,
    ipp_get_jobs, ipp_get_printer_attributes, ipp_get_printers, ipp_print_job, is_success_status,
    parse_ipp_uri, status_code_name,
};
pub use label::{LabelElement, LabelSpec};
pub use platform::{
    cancel_job, default_printer, guess_mime_from_path, list_jobs, list_printers, print_file, print_raw,
    printer_capabilities,
};
pub use raster::{DitherMode, MonoBitmap, QrEccLevel, dither_grayscale, dither_rgba, rasterize_qr};
pub use tcp::{DEFAULT_RAW_TCP_PORT, DEFAULT_TCP_TIMEOUT_MS, send_tcp_raw};
pub use tspl::{TsplEncoder, encode_tspl};
pub use types::{
    EngineInfo, JobState, PrintJob, PrintOptions, PrintResult, PrinterCapabilities, PrinterInfo,
    PrinterState, TcpSendResult,
};
pub use zpl::{ZplEncoder, encode_zpl};

/// Returns engine metadata and active protocols/backends for this build target.
pub fn engine_info() -> EngineInfo {
    #[cfg(unix)]
    let backends = vec![
        "cups-ipp".to_owned(),
        "lpstat".to_owned(),
        "ipp".to_owned(),
        "tcp-9100".to_owned(),
    ];
    #[cfg(windows)]
    let backends = vec!["winspool".to_owned(), "ipp".to_owned(), "tcp-9100".to_owned()];
    #[cfg(not(any(unix, windows)))]
    let backends = vec!["ipp".to_owned(), "tcp-9100".to_owned()];

    EngineInfo {
        name: "libprint".to_owned(),
        version: env!("CARGO_PKG_VERSION").to_owned(),
        pure_rust: true,
        protocols: vec![
            "ipp-1.1".to_owned(),
            "ipp-2.0".to_owned(),
            "tcp-9100".to_owned(),
            "escpos".to_owned(),
            "zpl2".to_owned(),
            "tspl2".to_owned(),
        ],
        backends,
    }
}
