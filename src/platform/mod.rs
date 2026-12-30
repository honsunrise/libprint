//! Cross-platform local printer discovery, capabilities, spooling, and job management.

use std::path::Path;

use crate::error::PrintError;
use crate::types::{PrintJob, PrintOptions, PrintResult, PrinterCapabilities, PrinterInfo};

#[cfg(unix)]
mod unix;
#[cfg(not(any(unix, windows)))]
mod unsupported;
#[cfg(windows)]
mod windows;

#[cfg(unix)]
use unix as imp;
#[cfg(not(any(unix, windows)))]
use unsupported as imp;
#[cfg(windows)]
use windows as imp;

/// Lists locally configured printers on the host OS.
///
/// Returns an empty list gracefully when no local print spooler is running.
pub fn list_printers() -> Result<Vec<PrinterInfo>, PrintError> {
    imp::list_printers()
}

/// Returns the host default printer, or `None` if no default is configured or no spooler is running.
pub fn default_printer() -> Result<Option<PrinterInfo>, PrintError> {
    imp::default_printer()
}

/// Queries capabilities of a locally configured printer queue.
pub fn printer_capabilities(printer_name: &str) -> Result<PrinterCapabilities, PrintError> {
    imp::printer_capabilities(printer_name)
}

/// Submits raw bytes directly to a locally configured printer queue.
pub fn print_raw(
    printer_name: &str,
    data: &[u8],
    options: Option<&PrintOptions>,
) -> Result<PrintResult, PrintError> {
    imp::print_raw(printer_name, data, options)
}

/// Reads a file from disk and submits its contents to a locally configured printer queue.
pub fn print_file(
    printer_name: &str,
    path: &Path,
    options: Option<&PrintOptions>,
) -> Result<PrintResult, PrintError> {
    let data = std::fs::read(path)?;
    let mut merged = options.cloned().unwrap_or_default();
    if merged.job_name.is_none() {
        merged.job_name = path.file_name().and_then(|s| s.to_str()).map(str::to_owned);
    }
    if merged.document_format.is_none() {
        merged.document_format = Some(guess_mime_from_path(path).to_owned());
    }
    imp::print_raw(printer_name, &data, Some(&merged))
}

/// Lists active print jobs on the local spooler (optionally filtered to `printer_name`).
pub fn list_jobs(printer_name: Option<&str>) -> Result<Vec<PrintJob>, PrintError> {
    imp::list_jobs(printer_name)
}

/// Cancels a print job on a locally configured printer queue.
pub fn cancel_job(printer_name: &str, job_id: u32) -> Result<(), PrintError> {
    imp::cancel_job(printer_name, job_id)
}

/// Guesses an IPP MIME document format from a file path extension.
pub fn guess_mime_from_path(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("pdf") => "application/pdf",
        Some("ps") => "application/postscript",
        Some("txt" | "log" | "md") => "text/plain",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        _ => "application/octet-stream",
    }
}
