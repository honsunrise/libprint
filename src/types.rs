//! Normalized cross-platform printer, capability, job, and transport data models.

#[cfg(feature = "nsh")]
use nsh_core::element::{JsObject, PropEnum};
use serde::{Deserialize, Serialize};

/// Normalized operational state of a printer queue (aligned with RFC 8011 `printer-state`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "nsh", derive(PropEnum))]
pub enum PrinterState {
    /// Printer is idle and ready to accept/process jobs (IPP enum 3).
    Idle,
    /// Printer is actively processing one or more jobs (IPP enum 4).
    Processing,
    /// Printer is stopped or paused (IPP enum 5).
    Stopped,
    /// Printer state could not be determined.
    #[default]
    Unknown,
}

impl PrinterState {
    /// Maps an RFC 8011 `printer-state` enum integer to [`PrinterState`].
    pub fn from_ipp_enum(value: i32) -> Self {
        match value {
            3 => Self::Idle,
            4 => Self::Processing,
            5 => Self::Stopped,
            _ => Self::Unknown,
        }
    }
}

/// Normalized summary of a local or network printer queue.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "nsh", derive(JsObject))]
pub struct PrinterInfo {
    /// Queue or printer name.
    pub name: String,
    /// IPP or device URI when reported by the spooler.
    pub uri: Option<String>,
    /// Human-readable description (`printer-info` or Win32 comment).
    pub description: Option<String>,
    /// Physical location string (`printer-location`).
    pub location: Option<String>,
    /// Driver or hardware model (`printer-make-and-model` or Win32 driver name).
    pub make_and_model: Option<String>,
    /// Operational queue state.
    pub state: PrinterState,
    /// IPP `printer-state-reasons` or platform status reason tokens.
    pub state_reasons: Vec<String>,
    /// Whether this printer is the host default queue.
    pub is_default: bool,
    /// Whether the queue is currently accepting new jobs.
    pub is_accepting_jobs: bool,
    /// Whether the queue is shared over the network.
    pub is_shared: bool,
    /// Discovery backend identifier (e.g. `"cups-ipp"`, `"lpstat"`, `"winspool"`, `"ipp"`).
    pub backend: String,
}

/// Normalized capabilities reported by a printer queue.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "nsh", derive(JsObject))]
pub struct PrinterCapabilities {
    /// Queue or printer name.
    pub printer_name: String,
    /// Canonical printer URI, if available.
    pub printer_uri: Option<String>,
    /// Supported MIME document formats (`document-format-supported`).
    pub document_formats: Vec<String>,
    /// Supported media sizes/names (`media-supported`).
    pub media_supported: Vec<String>,
    /// Default media name (`media-default`).
    pub media_default: Option<String>,
    /// Whether color output is supported (`color-supported`).
    pub color_supported: bool,
    /// Whether two-sided (duplex) printing is supported.
    pub duplex_supported: bool,
    /// Supported `sides` keywords (e.g. `"one-sided"`, `"two-sided-long-edge"`).
    pub sides_supported: Vec<String>,
    /// Supported output resolutions formatted as `<x>x<y>dpi` or `<x>x<y>dpcm`.
    pub resolutions_dpi: Vec<String>,
    /// Default copy count (`copies-default`).
    pub copies_default: Option<u32>,
    /// Maximum supported copy count (`copies-supported` upper bound).
    pub copies_max: Option<u32>,
    /// Supported URI security mechanisms (`uri-security-supported`).
    pub uri_security_supported: Vec<String>,
}

/// Normalized lifecycle state of a print job (aligned with RFC 8011 `job-state`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "nsh", derive(PropEnum))]
pub enum JobState {
    /// Queued and waiting to print (IPP enum 3).
    Pending,
    /// Held before processing (IPP enum 4).
    PendingHeld,
    /// Actively printing (IPP enum 5).
    Processing,
    /// Processing paused due to printer/media intervention (IPP enum 6).
    ProcessingStopped,
    /// Canceled by user or operator (IPP enum 7).
    Canceled,
    /// Aborted due to error (IPP enum 8).
    Aborted,
    /// Finished printing (IPP enum 9).
    Completed,
    /// Job state could not be determined.
    #[default]
    Unknown,
}

impl JobState {
    /// Maps an RFC 8011 `job-state` enum integer to [`JobState`].
    pub fn from_ipp_enum(value: i32) -> Self {
        match value {
            3 => Self::Pending,
            4 => Self::PendingHeld,
            5 => Self::Processing,
            6 => Self::ProcessingStopped,
            7 => Self::Canceled,
            8 => Self::Aborted,
            9 => Self::Completed,
            _ => Self::Unknown,
        }
    }
}

/// Normalized summary of a queued or completed print job.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "nsh", derive(JsObject))]
pub struct PrintJob {
    /// Numeric job identifier.
    pub id: u32,
    /// Target printer queue name.
    pub printer_name: String,
    /// Job title (`job-name`).
    pub title: Option<String>,
    /// Originating user name (`job-originating-user-name`).
    pub user: Option<String>,
    /// Current lifecycle state.
    pub state: JobState,
    /// Job state reasons (`job-state-reasons`).
    pub state_reasons: Vec<String>,
    /// Canonical IPP job URI when available.
    pub uri: Option<String>,
    /// Job size in bytes when reported.
    pub size_bytes: Option<u64>,
    /// Completed impressions/pages when reported.
    pub impressions_completed: Option<u32>,
}

/// Options controlling job submission to a local spooler or IPP printer.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "nsh", derive(JsObject))]
pub struct PrintOptions {
    /// Human-readable job title (`job-name`).
    pub job_name: Option<String>,
    /// MIME document format (e.g. `"application/octet-stream"`, `"application/pdf"`, `"text/plain"`).
    pub document_format: Option<String>,
    /// Number of copies to print.
    pub copies: Option<u32>,
    /// Media size keyword (e.g. `"iso_a4_210x297mm"`, `"na_letter_8.5x11in"`).
    pub media: Option<String>,
    /// Sides keyword (e.g. `"one-sided"`, `"two-sided-long-edge"`, `"two-sided-short-edge"`).
    pub sides: Option<String>,
    /// Originating user name sent in IPP `requesting-user-name`.
    pub user_name: Option<String>,
    /// Transport timeout in milliseconds.
    pub timeout_ms: Option<u32>,
}

/// Result returned when a print job is accepted by a local spooler or IPP server.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "nsh", derive(JsObject))]
pub struct PrintResult {
    /// Assigned job ID when reported by the backend.
    pub job_id: Option<u32>,
    /// Assigned job URI when reported by IPP.
    pub job_uri: Option<String>,
    /// Initial job state reported upon submission.
    pub job_state: JobState,
    /// Number of payload bytes transmitted.
    pub bytes_sent: u64,
    /// Backend that handled the submission (e.g. `"ipp"`, `"cups-ipp"`, `"lp"`, `"winspool"`).
    pub backend: String,
    /// Optional status message returned by the backend.
    pub message: Option<String>,
}

/// Result returned after transmitting raw bytes to a TCP JetDirect (port 9100) endpoint.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "nsh", derive(JsObject))]
pub struct TcpSendResult {
    /// Target host name or IP address.
    pub host: String,
    /// Target TCP port.
    pub port: u16,
    /// Total bytes written and flushed.
    pub bytes_sent: u64,
}

/// Runtime metadata describing the `libprint` engine capabilities.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "nsh", derive(JsObject))]
pub struct EngineInfo {
    /// Engine crate name.
    pub name: String,
    /// Engine semantic version.
    pub version: String,
    /// Whether wire protocols and encoders are implemented in pure Rust.
    pub pure_rust: bool,
    /// Supported protocol engines.
    pub protocols: Vec<String>,
    /// Active platform spooler backends on this build target.
    pub backends: Vec<String>,
}
