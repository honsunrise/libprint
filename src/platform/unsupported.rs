//! Fallback stub for targets without a local OS print spooler (e.g. WASM, mobile).

use crate::error::PrintError;
use crate::types::{PrintJob, PrintOptions, PrintResult, PrinterCapabilities, PrinterInfo};

pub(crate) fn list_printers() -> Result<Vec<PrinterInfo>, PrintError> {
    Ok(Vec::new())
}

pub(crate) fn default_printer() -> Result<Option<PrinterInfo>, PrintError> {
    Ok(None)
}

pub(crate) fn printer_capabilities(printer_name: &str) -> Result<PrinterCapabilities, PrintError> {
    Err(PrintError::Unavailable(format!(
        "local printer spooler is unavailable on this target (requested '{printer_name}')"
    )))
}

pub(crate) fn print_raw(
    printer_name: &str,
    _data: &[u8],
    _options: Option<&PrintOptions>,
) -> Result<PrintResult, PrintError> {
    Err(PrintError::Unavailable(format!(
        "local printer spooler is unavailable on this target (requested '{printer_name}')"
    )))
}

pub(crate) fn list_jobs(_printer_name: Option<&str>) -> Result<Vec<PrintJob>, PrintError> {
    Ok(Vec::new())
}

pub(crate) fn cancel_job(printer_name: &str, _job_id: u32) -> Result<(), PrintError> {
    Err(PrintError::Unavailable(format!(
        "local printer spooler is unavailable on this target (requested '{printer_name}')"
    )))
}
