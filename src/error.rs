//! Error types for `libprint`.

use thiserror::Error;

/// Error returned by printer discovery, IPP, TCP 9100, rasterization, and protocol encoding operations.
#[derive(Debug, Error)]
pub enum PrintError {
    /// Caller provided an invalid argument, URI, barcode payload, or dimension.
    #[error("{0}")]
    InvalidArgument(String),

    /// Wire-protocol encoding, decoding, or HTTP framing failure.
    #[error("protocol error: {0}")]
    Protocol(String),

    /// IPP server returned a non-successful status code (RFC 8011 §4.1.6).
    #[error("IPP status 0x{status_code:04x} ({status_name}): {message}")]
    IppStatus {
        /// Raw 16-bit IPP status code.
        status_code: u16,
        /// Standard RFC 8011 status name.
        status_name: String,
        /// Status message from the server, if provided.
        message: String,
    },

    /// Network, socket, or filesystem I/O failure.
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    /// Operation exceeded its configured timeout.
    #[error("timeout: {0}")]
    Timeout(String),

    /// Local print spooler or requested backend is unavailable on this host.
    #[error("print subsystem unavailable: {0}")]
    Unavailable(String),

    /// Requested printer or print job was not found.
    #[error("not found: {0}")]
    NotFound(String),

    /// Failed to rasterize QR matrix or monochrome bitmap.
    #[error("raster error: {0}")]
    Render(String),
}

impl PrintError {
    /// Returns a stable machine-readable error code for this error variant.
    pub fn code(&self) -> &'static str {
        match self {
            Self::InvalidArgument(_) => "EINVAL",
            Self::Protocol(_) => "EPROTO",
            Self::IppStatus { .. } => "ERR_IPP_STATUS",
            Self::Io(_) => "EIO",
            Self::Timeout(_) => "ETIMEDOUT",
            Self::Unavailable(_) => "ERR_UNAVAILABLE",
            Self::NotFound(_) => "ENOENT",
            Self::Render(_) => "ERR_RENDER",
        }
    }
}
