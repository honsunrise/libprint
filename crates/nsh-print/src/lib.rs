//! Native Shell (`nshm`) cross-platform printer/IPP/TCP-9100 queue and pure-Rust thermal
//! receipt & label protocol module backed by [`libprint`].
//!
//! Pure protocol and raster encoding (`encodeEscPos`, `encodeZpl`, `encodeTspl`, `rasterizeQr`,
//! `ditherBitmap`) requires no OS capabilities. Local printer discovery, queue queries, and
//! spooler operations require `capabilities.application`; network IPP and raw TCP 9100 transport
//! require `capabilities.network`; `printFile` additionally requires `capabilities.fs.read` with
//! symlink canonicalization.

#![deny(missing_docs)]
#![forbid(unsafe_code)]

pub mod error;
#[cfg(feature = "nsh")]
pub mod nsh_api;

pub use error::NshPrintError;
pub use libprint::{
    BarcodeHri, BarcodeType, CutMode, DEFAULT_IPP_PORT, DEFAULT_IPP_TIMEOUT_MS, DEFAULT_RAW_TCP_PORT,
    DEFAULT_TCP_TIMEOUT_MS, DitherMode, EngineInfo, EscPosEncoder, EscPosFont, IPP_V1_1, IPP_V2_0,
    IppAttribute, IppAttributeGroup, IppEndpoint, IppRequest, IppResponse, IppValue, JobState, LabelElement,
    LabelSpec, MonoBitmap, OP_CANCEL_JOB, OP_CUPS_GET_DEFAULT, OP_CUPS_GET_PRINTERS, OP_GET_JOB_ATTRIBUTES,
    OP_GET_JOBS, OP_GET_PRINTER_ATTRIBUTES, OP_PRINT_JOB, OP_VALIDATE_JOB, PrintError, PrintJob,
    PrintOptions, PrintResult, PrinterCapabilities, PrinterInfo, PrinterState, QrEccLevel, ReceiptOp,
    ReceiptSpec, TcpSendResult, TextAlign, TsplEncoder, ZplEncoder, cancel_job, decode_request,
    decode_response, default_printer, dither_grayscale, dither_rgba, encode_escpos, encode_request,
    encode_response, encode_tspl, encode_zpl, engine_info, execute_ipp_request, format_columns_row,
    guess_mime_from_path, ipp_cancel_job, ipp_get_jobs, ipp_get_printer_attributes, ipp_get_printers,
    ipp_print_job, is_success_status, list_jobs, list_printers, parse_ipp_uri, print_file, print_raw,
    printer_capabilities, rasterize_qr, send_tcp_raw, status_code_name,
};
#[cfg(feature = "nsh")]
pub use nsh_api::{
    Print, authorize_file_read, authorize_ipp_endpoint, authorize_local_print, authorize_tcp_network,
};

/// Native Shell (`nshm`) entry point exporting `Print` under `"nsh-print"`.
#[cfg(feature = "nsh")]
#[nsh_core::element::native_module("nsh-print")]
fn native(registry: &mut nsh_core::element::Registry) {
    registry.module::<nsh_api::Print>();
}
